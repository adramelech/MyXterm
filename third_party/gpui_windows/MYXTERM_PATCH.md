# gpui_windows (Zed 46375fb), vendored and patched by MyXterm

This directory is **`crates/gpui_windows` of Zed** (Apache-2.0, <https://github.com/zed-industries/zed>, revision
`46375fbf64574f01dc08fd2d2998aa7bbb7f0377`, the same revision as every other GPUI crate in `apps/desktop/Cargo.toml`)
with one MyXterm patch. It replaces the git crate through `[patch."https://github.com/zed-industries/zed"]` in the root
`Cargo.toml`. It is GPUI's Windows backend; it compiles to nothing on macOS and Linux.

## What is here, and how to check it

| file | origin |
|---|---|
| everything except the three below | Zed's `crates/gpui_windows` at the revision above, unmodified, then `myxterm.patch` applied |
| `LICENSE-APACHE` | Zed's root `LICENSE-APACHE` at that revision (upstream's crate directory has a symlink to it) |

The crate is Apache-2.0, except `src/alpha_correction.hlsl`, which upstream adapted from Microsoft Terminal under the MIT
licence (its header names the source; unmodified here).
| `myxterm.patch` | the complete MyXterm change, as a unified diff against upstream |
| `MYXTERM_PATCH.md` | this file |

`scripts/vendor/gpui_windows.sh check` fetches that one directory of Zed at that revision (sparse, depth 1), applies
`myxterm.patch` and compares the result with this directory file by file; it also fails when `apps/desktop/Cargo.toml`
pins GPUI at another revision. CI runs it on every push (`security.yml`). The patch's unit tests run on the Windows CI
runner (`ci-desktop.yml`, "Vendored gpui_windows tests"). Every file the patch touches starts with a "Modified by the
MyXterm project" line (Apache-2.0 section 4(b)).

## The patch

1. **`Cargo.toml`**: the keys upstream inherits from Zed's workspace (`edition`, `publish`, dependency versions and
   features) written out with the values in Zed's root `Cargo.toml` at the same revision; of Zed's workspace lints only
   the rustc one (`unexpected_cfgs = "allow"`) is kept, Zed's clippy settings are not (clippy does not run on this copy); the Zed crates it uses
   (`gpui`, `gpui_util`, `collections`, `scheduler`) and `scap` point at the same git revisions as before. Cargo.lock
   resolves to the same packages as without the patch.
2. **`src/direct_write.rs`: aliased text when Windows font smoothing is off** (issue
   [#277](https://github.com/adramelech/MyXterm/issues/277), BUG-128). Upstream reads only `SPI_GETFONTSMOOTHINGTYPE`
   (ClearType or standard), so with "Smooth edges of screen fonts" switched off it still draws grayscale-antialiased
   glyphs, which look soft next to Xshell, conhost or a browser on the same screen. The patch also reads
   `SPI_GETFONTSMOOTHING`; when it is off, monochrome glyphs are rasterized with `DWRITE_RENDERING_MODE1_ALIASED` and
   grid fitting (1-bit coverage, like GDI's non-antialiased text). This applies to all of the app's text, not only the
   terminal, as it does for other Windows programs. Colour glyphs (emoji) keep their antialiasing, and so does a glyph
   requested as subpixel (ClearType) text, which an aliased analysis cannot produce. With smoothing on, nothing
   changes. The setting is read once at start, as upstream reads the smoothing type. A failed query keeps upstream's
   default. Unit tests (`myxterm_text_smoothing_tests`, Windows CI): the decision, and that a Consolas glyph rasterized
   with smoothing off has only 0 and 255 coverage while with smoothing on it has antialiased edges.

3. **`src/myxterm_caption.rs` (new), `src/events.rs`, `src/window.rs`, `src/gpui_windows.rs`: moving the window by
   its title bar** (issue [#287](https://github.com/adramelech/MyXterm/issues/287), BUG-136). On Windows 10 1809 the
   window could not be moved by its title bar until it had been minimized and restored from the taskbar: each press on
   the caption drew it inactive and nothing moved. Upstream answers every `WM_MOUSEACTIVATE` with `MA_ACTIVATE`;
   Windows' own default is `MA_NOACTIVATE` for a left press on `HTCAPTION`, with the activation done by
   `DefWindowProc` while it handles the press, before it starts the move. The patch keeps Windows' answer for a left
   press on the caption (every other press is still activated eagerly). Before such a press reaches the app or
   `DefWindowProc`, the window takes the foreground if it doesn't have it (the press is the thread's own input) and
   a mouse capture still held from an earlier press is released. `MYXTERM_DEBUG_WINDOW_LOG=<file>` appends the
   activation, focus, capture, press and move-loop messages, with the foreground, active, focus and capture windows
   (class names and process ids, never titles), for a case that still fails on a user's machine; nothing is logged
   without it. When the window is shown and whenever it loses activation, the log also names the window under the
   cursor, the foreground thread's active/capture/move windows and the visible windows above this one that overlap
   it (class, process, rectangle, extended style, cloaked), and at show whether ConEmu's injected ConEmuHk library is
   loaded: the reporter's second log showed a caption press that never reached the window. Unit tests
   (`myxterm_caption_tests`, Windows CI): the `WM_MOUSEACTIVATE` answer, the logged messages and when the extra
   lines are written. Drop it once upstream treats caption presses this way and #287 is understood.

4. **`src/platform.rs`, `src/myxterm_caption.rs`: DirectComposition off by default before Windows 10 2004** (issue
   [#287](https://github.com/adramelech/MyXterm/issues/287), BUG-136, the cause of item 3's report). On a Windows 10
   1809 (17763) VM, a press on the title bar of a window drawn through DirectComposition (`WS_EX_NOREDIRECTIONBITMAP`)
   never reached the window: the desktop's thread was activated instead and nothing moved, however MyXterm was
   started. With `GPUI_DISABLE_DIRECT_COMPOSITION=1` the same build moved. Upstream turns DirectComposition off only
   when that variable is `1`/`true`; the patch also turns it off when the variable is unset and the build is older
   than 19041 (Windows 10 2004), and `0`/`false` keeps it on. Windows 10 22H2, Server 2022 and Windows 11 are
   unchanged. Unit test (`myxterm_caption_tests`, Windows CI): the decision by variable and build. Drop it once
   upstream handles old Windows 10 builds itself.
5. **`src/events.rs`: Alt codes from the numeric keypad stay Windows' own** (issue
   [#463](https://github.com/adramelech/MyXterm/issues/463), BUG-215). Upstream hands every key press to the
   application first, and Windows assembles an Alt code (Alt+0233 = é) only from presses the application left alone. A
   terminal takes Alt+key as ESC and the key, and Alt+1…Alt+9 are tab shortcuts, so the codes never worked. The patch
   reports a keypad digit with Alt alone as not handled before the application sees it. Num Lock must be on, and the
   hexadecimal form (Alt and the keypad's +) is not covered. In an RDP or VNC tab the remote gets the character, not the
   digits. Unit test
   (`myxterm_alt_code_tests`, Windows CI): which presses count.
6. **`src/myxterm_native_views.rs` (new), marked hooks in `src/window.rs`, `src/events.rs`, `src/directx_renderer.rs`
   and `src/gpui_windows.rs`, one more feature of `windows` in `Cargo.toml`: a page of another engine beneath GPUI's own
   picture** (PROTO-008, web pages in a tab). GPUI's `NativeView` exists upstream for macOS only. While a page is on
   screen, the window's composition tree is a container with the pages, each on an opaque colour, below the picture of
   GPUI, which leaves an opening over a page that is in the tree and nowhere else; with no page the tree is upstream's.
   Mouse messages over a page go to it. GPUI's focus decides who has the keyboard, and a page that takes it by itself
   loses it again. A lost graphics device gives every page a new place. Unit tests (`myxterm_native_views`, Windows CI):
   the opening, the order, the pointer's captures; the whole of it with the real engine in `crates/webview`'s
   `engine_win` test. Drop it once upstream has `NativeView` on Windows: every new GPUI revision costs a re-port of the
   hooks until then.

## Re-vendoring

When GPUI's revision changes in `apps/desktop/Cargo.toml`: set `ZED_REV` in `scripts/vendor/gpui_windows.env`, copy the
new upstream `crates/gpui_windows` over this directory (keep the files above), redo both parts of the patch by
hand (the `Cargo.toml` values come from Zed's root `Cargo.toml` at the new revision), run
`scripts/vendor/gpui_windows.sh diff`, then `check`, and the Windows build and tests in CI. Drop the patch once upstream
honours `SPI_GETFONTSMOOTHING` itself.

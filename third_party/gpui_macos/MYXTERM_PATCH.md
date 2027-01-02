# gpui_macos (Zed 46375fb), vendored and patched by MyXterm

This directory is **`crates/gpui_macos` of Zed** (Apache-2.0, <https://github.com/zed-industries/zed>, revision
`46375fbf64574f01dc08fd2d2998aa7bbb7f0377`, the same revision as every other GPUI crate in `apps/desktop/Cargo.toml`)
with one MyXterm patch. It replaces the git crate through `[patch."https://github.com/zed-industries/zed"]` in the root
`Cargo.toml`. It is GPUI's macOS backend; it compiles to nothing on Windows and Linux.

## What is here, and how to check it

| file | origin |
|---|---|
| everything except the three below | Zed's `crates/gpui_macos` at the revision above, unmodified, then `myxterm.patch` applied |
| `LICENSE-APACHE` | Zed's root `LICENSE-APACHE` at that revision (upstream's crate directory has a symlink to it) |
| `myxterm.patch` | the complete MyXterm change, as a unified diff against upstream |
| `MYXTERM_PATCH.md` | this file |

`scripts/vendor/gpui_macos.sh check` fetches that one directory of Zed at that revision (sparse, depth 1), applies
`myxterm.patch` and compares the result with this directory file by file; it also fails when `apps/desktop/Cargo.toml`
pins GPUI at another revision. CI runs it on every push (`security.yml`). Every file the patch touches starts with a
"Modified by the MyXterm project" line (Apache-2.0 section 4(b)).

## The patch

1. **`Cargo.toml`**: the keys upstream inherits from Zed's workspace written out with the values in Zed's root
   `Cargo.toml` at the same revision, as in `third_party/gpui_windows`; Cargo.lock resolves to the same packages as
   without the patch. Two new cargo features, `public-api-only` and `no-programs`, off by default.
2. **`src/window.rs`: feature `public-api-only`**. Upstream uses private AppKit names in five places; Apple can change or
   remove those in any macOS release. **Without the feature nothing changes**, and MyXterm is built without it. With it
   the program holds none of these names.

   | upstream | with `public-api-only` |
   |---|---|
   | overrides `_opaqueRectForWindowMoveWhenInTitlebar`: an empty rect, or the whole view when `app_owns_titlebar_drag` is set | no override. AppKit's own answer is the empty rect too (measured on macOS 26.6), so moving a window by its title bar is as before. `app_owns_titlebar_drag` does nothing; MyXterm doesn't set it |
   | overrides `_windowRestorationOptions` (and looks up the private class `NSWindowRestorationOptions`) to put a restored window on its old Space | no override: a window whose native state is restored opens on the current Space. MyXterm keeps its own window position and doesn't restore native state |
   | double click on the title bar with the system setting "Fill" calls `_zoomFill:` | calls `zoom:` (upstream's own fallback): the window is zoomed, without the margins of tiled windows |
   | diagonal resize cursors `_windowResizeNorthWestSouthEastCursor`, `_windowResizeNorthEastSouthWestCursor` | `frameResizeCursorFromPosition:inDirections:` (public since macOS 15), before that the left-right cursor. MyXterm asks for diagonal cursors on Linux only |
   | a blurred window background hides AppKit's private `CAChameleonLayer` and removes a filter from its backdrop layer | the system's material as it is, with its tint. MyXterm has no blurred window |

   `scripts/release/macos-private-api.sh` looks for private names in the finished programs.
3. **`src/platform.rs`: feature `no-programs`**. Upstream starts two programs; the Mac App Store edition starts none but its
   own (`crates/spawn-lock`), and turns both features on. **Without the feature nothing changes.**

   | upstream | with `no-programs` |
   |---|---|
   | `restart`: `/bin/bash` waits for the end of the app and runs `open` | writes an error into the log and starts nothing. MyXterm doesn't call it: "Restart now" has its own way (`crates/mac-sandbox/src/restart.rs`) |
   | `open_with_system`: runs `open -- <path>` | `NSWorkspace openURL:`, macOS's own call for the same. MyXterm uses it for "Open the fonts folder" |

   `crates/spawn-lock/tests/every_start.rs` fails when this crate starts a program that `no-programs` doesn't take out.
4. **`src/myxterm_before_end.rs` (new), `src/platform.rs`, `src/gpui_macos.rs`: a question before the end** (EDIT-001).
   Upstream has no `applicationShouldTerminate:`, so Quit in the Dock, log out and shut down end the app at once.
   `myxterm_before_end` gives the app a say; MyXterm uses it for text that isn't saved. Without the call nothing changes.

## Re-vendoring

When GPUI's revision changes in `apps/desktop/Cargo.toml`: set `ZED_REV` in `scripts/vendor/gpui_macos.env`, copy the
new upstream `crates/gpui_macos` over this directory (keep the files above), redo the four parts of the patch by hand,
run `scripts/vendor/gpui_macos.sh diff`, then `check`. Look for new `sel!(_…)`, `_name` messages and private class names, and for new `new_std_command`.

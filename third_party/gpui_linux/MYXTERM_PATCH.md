# MyXterm patch to `gpui_linux`

Base: `crates/gpui_linux` from Zed `46375fbf64574f01dc08fd2d2998aa7bbb7f0377`, recorded in
`scripts/vendor/gpui_linux.env`. `myxterm.patch` is the complete delta and `bash scripts/vendor/gpui_linux.sh check`
rebuilds the vendored copy from that source and checks for drift.

The patch makes this crate build outside Zed's workspace and lets its X11 backend host MyXterm's GTK WebKit window as
a GPUI native view. It pumps GTK events from GPUI's calloop, positions the GTK window over the page bounds, hides it
when the native view is not painted, forwards focus and key events, and keeps the GTK window transient to MyXterm.
Wayland support remains supplied by the pinned upstream crate; MyXterm selects only its X11 feature.

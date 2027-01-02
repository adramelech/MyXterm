## Components that are not Rust crates

| Component | Licence | Where it is | Notes |
|---|---|---|---|
| JetBrains Mono 2.304 (Regular, Medium, Bold) | SIL Open Font License 1.1 | embedded in `myxterm` on every platform | default terminal and mono UI font; unmodified, from the official release `JetBrainsMono-2.304.zip` (github.com/JetBrains/JetBrainsMono); full licence text below |
| russh 0.65.4 (Rust crate), **modified** | Apache-2.0 | linked into `myxterm` (the built-in SSH client) | a copy of the crates.io crate with MyXterm's change to SSH window adjustment, kept in `third_party/russh`; the changes are `third_party/russh/myxterm.patch`, described in `third_party/russh/MYXTERM_PATCH.md`, and every modified file says so; © 2016 Pierre-Étienne Meunier and the russh contributors (github.com/Eugeny/russh); attribution in `NOTICE`; it is also in the crates list below |
| libxkbcommon-x11 | MIT | shared library in the Linux portable archive (`lib/`) and the AppImage (`usr/lib/`) only | unmodified, as packaged in AlmaLinux 9; absent on a stock Ubuntu desktop; full licence text below and in `lib/licenses/` |
| libxcb-xkb (part of libxcb) | X11 (MIT) | shared library in the Linux portable archive (`lib/`) and the AppImage (`usr/lib/`) only | unmodified, as packaged in AlmaLinux 9; needed by libxkbcommon-x11; full licence text below and in `lib/licenses/` |
| Tango `utilities-terminal` icon | public domain | the AppImage only (its file icon) | from the Tango Desktop Project's icon theme, released into the public domain; a placeholder until MyXterm has its own logo |
| Rust standard library (`std`, `core`, `alloc` and the crates they are built from) | MIT OR Apache-2.0 (used under Apache-2.0) | linked into `myxterm`, `myxterm-vnc-engine`, `myxterm-rdp-engine` and `myxterm-unix` | © The Rust Project contributors (rust-lang.org); the Apache-2.0 text is in the crates section below |
| brush-core 0.6.0 (Rust crate), **modified** | MIT | `myxterm-unix.exe` (the Unix shell), Windows only | the shell of the brush project, © 2024 reuben olinsky (github.com/reubeno/brush); the changes are `engines/unix-tools/vendor/brush-core/myxterm.patch`, described in `MYXTERM_PATCH.md` beside it; also in the crates list below |
| crossterm 0.29.0 (Rust crate), **modified** | MIT | `myxterm-unix.exe`, Windows only | © 2019 Timon (github.com/crossterm-rs/crossterm); the change is `engines/unix-tools/vendor/crossterm/myxterm.patch`, described beside it |
| findutils, diffutils, sed and uu_grep of uutils (Rust crates), **modified** | MIT (diffutils: MIT OR Apache-2.0) | `myxterm-unix.exe`, Windows only | © the uutils developers (github.com/uutils); the changes are in `engines/unix-tools/vendor/<name>/myxterm.patch`; also in the crates list below, with uutils' coreutils, which are unmodified |
| GoAWK 1.34.0, **modified**, with the Go standard library and runtime | MIT; Go: BSD-3-Clause | the separate program `myxterm-awk.exe`, Windows only | by Ben Hoyt (github.com/benhoyt/goawk); the changes are `packaging/windows/unix-tools/patches/goawk-windows.patch`; full licence texts below |
| less 710 | Less License (2-clause BSD) | the separate program `myxterm-less.exe`, Windows only | by Mark Nudelman (greenwoodsoftware.com/less), unmodified, built without the ways to start other programs; less is offered under this licence or the GPL, and MyXterm uses this one; contains parts of the MinGW-w64 runtime, whose notices are in `UNIX-TOOLS-NOTICES.txt` beside the program; full licence text below |
| Microsoft Visual C++ runtime (static) | Microsoft Visual Studio licence terms (redistributable code) | linked into the Windows binaries only | so the program starts on a Windows without the Visual C++ redistributable |

Used from the user's own system, and not part of any package: the ALSA library, `libasound.so.2` (LGPL-2.1-or-later,
alsa-project.org). No package of MyXterm contains it or any part of its source; MyXterm holds only the declarations of
seven functions and five constants, written from the public interface. On Linux, only in an RDP session with sound and
only when the first sound plays, `myxterm-rdp-engine` loads the copy installed on the user's system into its own process
(dynamic linking at run time), together with whatever ALSA plugins that system configures (for example PipeWire's or
PulseAudio's), which are equally not ours and not shipped. The user may replace or remove that library freely; without it
there is no sound and nothing else changes.

The interface icons (`apps/desktop/assets/icons/`) and the Windows application icon are part of MyXterm itself
(Apache-2.0, see `LICENSE`).

Policy (enforced in CI by `deny.toml` and `about.toml`): only permissive licences (Apache-2.0, MIT, BSD, ISC, Zlib,
Unicode and similar) and MPL-2.0 (copyleft per file; used unmodified) are linked into the binaries. GPL, AGPL and LGPL
code is never built into or shipped with the binaries. One LGPL system library is loaded at run time (above); other such
tools run only as separate programs the user installs.

## Components that are not Rust crates

| Component | Licence | Where it is | Notes |
|---|---|---|---|
| JetBrains Mono 2.304 (Regular, Medium, Bold) | SIL Open Font License 1.1 | embedded in `myxterm` on every platform | default terminal and mono UI font; unmodified, from the official release `JetBrainsMono-2.304.zip` (github.com/JetBrains/JetBrainsMono); full licence text below |
| russh 0.65.4 (Rust crate), **modified** | Apache-2.0 | linked into `myxterm` (the built-in SSH client) | a copy of the crates.io crate with MyXterm's change to SSH window adjustment, kept in `third_party/russh`; the change is `third_party/russh/myxterm.patch`, described in `third_party/russh/MYXTERM_PATCH.md`, and every modified file says so; © 2016 Pierre-Étienne Meunier and the russh contributors (github.com/Eugeny/russh); attribution in `NOTICE`; it is also in the crates list below |
| libxkbcommon-x11 | MIT | shared library in the Linux portable archive (`lib/`) and the AppImage (`usr/lib/`) only | unmodified, as packaged in AlmaLinux 9; absent on a stock Ubuntu desktop; full licence text below and in `lib/licenses/` |
| libxcb-xkb (part of libxcb) | X11 (MIT) | shared library in the Linux portable archive (`lib/`) and the AppImage (`usr/lib/`) only | unmodified, as packaged in AlmaLinux 9; needed by libxkbcommon-x11; full licence text below and in `lib/licenses/` |
| Tango `utilities-terminal` icon | public domain | the AppImage only (its file icon) | from the Tango Desktop Project's icon theme, released into the public domain; a placeholder until MyXterm has its own logo |
| Rust standard library (`std`, `core`, `alloc` and the crates they are built from) | MIT OR Apache-2.0 (used under Apache-2.0) | linked into `myxterm`, `myxterm-vnc-engine` and `myxterm-rdp-engine` | © The Rust Project contributors (rust-lang.org); the Apache-2.0 text is in the crates section below |
| Microsoft Edge WebView2 loader (`WebView2LoaderStatic.lib`) | BSD-3-Clause | linked into the Windows binaries only | © Microsoft Corporation; unmodified, from the WebView2 SDK 1.0.3650.58 as the crate `webview2-com-sys` carries it. It finds the WebView2 that is part of Windows; the engine itself is not shipped; full licence text below |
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

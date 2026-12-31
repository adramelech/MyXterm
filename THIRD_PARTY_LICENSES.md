# Third-party licences

PLACEHOLDER: the full file is generated when the packages are built. Every MyXterm package (`.zip`, `.tar.gz`,
`.dmg`, `.msi`, `.msix`, `.deb`, `.rpm`, AppImage) carries the generated `THIRD_PARTY_LICENSES.md` in place of this
one: the licence text and the crate list for everything linked into `myxterm` and `myxterm-rdp-engine`
(several hundred Rust crates), the bundled font and the two libraries bundled on Linux. The release
build fails if that file cannot be generated or if a package still carries this placeholder.

Where it comes from:

- `about.toml`: the accepted licences (the same list as `deny.toml`, checked) and the release targets.
- `scripts/release/third_party_notices.py`: runs `cargo about` for both workspaces and adds the components below.
- `packaging/notices/`: the template and the list of components that are not Rust crates.

To build it yourself (needs [`cargo-about`](https://github.com/EmbarkStudios/cargo-about), the version pinned in
`.github/workflows/release-build.yml`):

```sh
python3 scripts/release/third_party_notices.py generate \
  --libxkbcommon-license /usr/share/licenses/libxkbcommon/LICENSE --out target/THIRD_PARTY_LICENSES.md
```

Components that are not Rust crates (full list and licence texts in the generated file):

| Component | Licence | Where |
|---|---|---|
| JetBrains Mono 2.304 | SIL Open Font License 1.1 (`apps/desktop/assets/fonts/JetBrainsMono-OFL.txt`) | embedded in the program |
| russh 0.65.4, modified copy in `third_party/russh` | Apache-2.0 (`third_party/russh/LICENSE.txt`; changes in `third_party/russh/MYXTERM_PATCH.md`) | linked into the program |
| russh-sftp 4.0.0, modified copy in `third_party/russh-sftp` | Apache-2.0 (`third_party/russh-sftp/LICENSE`; changes in `third_party/russh-sftp/MYXTERM_PATCH.md`) | linked into the program |
| gpui_windows (Zed 46375fb), modified copy in `third_party/gpui_windows` | Apache-2.0 (`third_party/gpui_windows/LICENSE-APACHE`; changes in `third_party/gpui_windows/MYXTERM_PATCH.md`); one shader adapted by Zed from Microsoft Terminal, MIT | linked into the Windows program |
| gpui_macos (Zed 46375fb), modified copy in `third_party/gpui_macos` | Apache-2.0 (`third_party/gpui_macos/LICENSE-APACHE`; changes in `third_party/gpui_macos/MYXTERM_PATCH.md`) | linked into the macOS program |
| libxkbcommon and libxkbcommon-x11 (one matching set) | MIT | Linux portable archive and AppImage only |
| libxcb-xkb | X11 (`packaging/licenses/libxcb-COPYING`) | Linux portable archive and AppImage only |

Policy (enforced by `deny.toml`): only permissive licences and MPL-2.0 (per-file copyleft, used unmodified) are linked
into the binaries. GPL, AGPL and LGPL code is never built into or shipped with the binaries. One LGPL system library, the
user's own ALSA library on Linux, is loaded at run time (`docs/architecture/adr/ADR-0018-system-alsa-at-run-time.md`);
other such tools run only as separate programs the user installs.

# ADR-0018: The system's ALSA library (LGPL), loaded at run time and never shipped

- Status: accepted (owner, 2026-12-25), for exactly what the decision below says
- Feature: PROTO-107 (sound in RDP tabs)
- Design: `docs/design/RDP_SOUND.md`

## Context
Sound on Linux goes through ALSA: PipeWire and PulseAudio offer themselves as an ALSA device too, so one interface
reaches all three. The library is `libasound.so.2` (alsa-project.org, LGPL-2.1-or-later). MyXterm's policy was that no
LGPL code is ever linked, and `deny.toml` asks for an ADR before a system LGPL library is used.

`cpal`, which plays the sound on macOS and Windows, links `libasound` on Linux: the RDP helper would not even start on a
computer without it, and an RDP tab would fail for want of sound.

## Decision
1. On Linux, `myxterm-rdp-engine` may load `libasound.so.2` **of the user's own system** into its process with the
   system's loader, at run time (`crates/alsa-out`). Only in an RDP session with sound, and only when the first sound
   plays. The library brings whatever ALSA plugins that system configures.
2. **It is never in a package of ours**: not in the .deb, .rpm, portable archive or AppImage, nor in any format added
   later. `release-build.yml` checks the four. The .deb and .rpm don't require it either.
3. **We never change it**, and hold none of its source: only declarations of seven functions and five constants, written
   from the public interface. The user may replace or remove the library freely; without it there is no sound and
   everything else works.
4. The notices name the library, its licence and how it is used (`packaging/notices/components.md`).

This is one exception for one library used in one way. Any other LGPL library, or this one used in another way, needs a
decision of its own.

## Consequences
- Shipping a copy would bring duties this decision does not take on: the licence text, the library's source or an offer
  of it, and a way to replace the copy. A bundling package format must therefore leave `libasound` out and use the
  system's.
- `cpal` stays out of the Linux build; `security.yml` checks the helper's dependency tree for it.
- On a system without the library the tab says "No sound" and names what is missing.

## Alternatives
- **Link it** (what `cpal` does): the helper would need it to start.
- **Ship it**: the duties above, and a copy that may not fit the system's PipeWire or PulseAudio plugins.
- **Speak PipeWire's or PulseAudio's protocol**: two more protocols, and nothing for a plain ALSA system.

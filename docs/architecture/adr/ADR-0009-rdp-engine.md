# ADR-0009: RDP in a tab: helper engine, security negotiation, graphics pipeline

Status: **Accepted** · 2026-11-29 · feature PROTO-003 (experimental) · research: `docs/research/RDP_EMBED_2026-11-28.md`

## Context
PROTO-003 opens RDP sessions in a MyXterm tab. The first slice (2026-11-28) worked against Windows Server 2022 with
NLA, but two common Linux servers failed:
- **xrdp** has no CredSSP. Asked for NLA only, it falls back to Standard RDP Security, which MyXterm refuses. FreeRDP,
  asking for TLS as well, gets TLS and signs in with the Client Info credentials.
- **GNOME Remote Desktop** (the default RDP server on current Ubuntu) has no bitmap path at all: after NLA it closes
  the connection when the client does not advertise the graphics pipeline ([MS-RDPEGFX]).

## Decision
1. **Engine.** One `myxterm-rdp-engine` helper process per tab (own workspace and lockfile: IronRDP's sspi/picky pin
   pre-release `rsa`/`pkcs1` that can't share a lockfile with russh). IronRDP sub-crates pinned exactly
   (connector 0.12, session 0.13, egfx 0.5, dvc 0.10, graphics 0.11). MyXterm does the TLS upgrade with its own
   verifier (`crates/tlstrust`: OS trust, per host:port pin, a changed certificate is a hard stop). The app talks to
   the helper over a versioned, length-capped binary pipe protocol (`crates/rdp/src/proto.rs`, v5) and checks the
   order of every helper event (`Sequence`): the helper relays server data and is untrusted.
2. **Security negotiation** (`crates/rdp/src/negotiation.rs`). A per-session setting "Require NLA":
   - *Require*: X.224 requests HYBRID | HYBRID_EX only.
   - *Prefer* (the default): requests SSL | HYBRID | HYBRID_EX; the server picks, NLA whenever it can.
   - The server's selection is decided before the connector sees it: exactly one of SSL, HYBRID, HYBRID_EX, and only
     one that was requested; anything else (Standard RDP Security, two protocols, RDSTLS, RDSAAD, unknown bits) is a
     typed refusal before TLS that names what the server selected.
   - **Standard RDP Security is never offered or accepted, and there is no setting to allow it**: IronRDP implements
     it only without encryption, so allowing it would send the password in the clear.
   - The old `tls_without_nla = true` key reads as *Prefer* and is never written again.
3. **The password** is asked for (`NeedPassword { nonce, nla }`) only after the certificate is verified, on both
   paths. NLA: it goes to CredSSP. TLS without NLA: into the Client Info PDU with INFO_AUTOLOGON; an empty answer
   means the server's own sign-in screen. Because the X.224 selection is cleartext and forgeable, and on the TLS path
   whoever holds the accepted certificate receives the password, the app keeps a **per host:port record**
   (`crates/rdp/src/host_security.rs`, `rdp_security.txt` next to the pins): the first TLS-only sign-in to a host
   asks for consent; TLS after NLA was seen there (or for a host with a remembered credential) shows a stronger
   downgrade card; only an accepted host gets its password (typed or saved) without asking. "Remember this password"
   still stores only after an NLA success.
4. **Graphics pipeline.** Advertised by default to every server (RNS_UD_CS_SUPPORT_DYNVC_GFX_PROTOCOL, 32 bpp, the
   `Microsoft::Windows::RDS::Graphics` dynamic channel), using IronRDP's `GraphicsPipelineClient` (ZGFX, every GFX
   PDU, frame acknowledgement, bitmap cache; Uncompressed, Planar, ClearCodec, RemoteFX, RFX Progressive, Alpha)
   composited by `ActiveStage` into the session image. MyXterm adds (`engines/rdp-engine/src/gfx.rs`): capability sets
   with AVC disabled and the small cache; a check that the server confirmed exactly one of them; H.264 refused
   loudly (a stand-in decoder records any AVC frame and the session ends with a clear message); fixed-key diagnostics;
   at most one DesktopSize per server message and a reset rate limit. A per-session escape hatch "legacy bitmap
   graphics" turns it off; a GFX failure card offers "Reconnect with legacy graphics" as an explicit, one-time action.
5. **H.264 (AVC420/AVC444) is not built.** OpenH264 is a licensing and distribution decision for the owner (patents,
   Cisco's binary licence). The engine feature `h264` is a `compile_error!` stub; a test keeps `openh264` out of the
   helper's lockfile.
6. **Memory.** IronRDP bounds surfaces and cache, but not their sum with transient decode buffers. The helper has a
   process-wide ceiling: a counting global allocator (the helper's only `unsafe`) refuses allocations past 768 MiB
   (the helper aborts), and the session ends cleanly once the high-water mark passes 512 MiB. Proposed numbers, not
   yet measured against a 4K GNOME session.
7. **Errors** name the phase (connection, X.224, TLS, CredSSP, capabilities, GFX, session, engine), what the server
   selected or required, and the next step; the raw text sits under Details. Advice that weakens a setting is worded
   by the app from its own state and warns that something on the network may be interfering.

8. **Server handover** (GNOME Remote Desktop's remote login: NLA, then a Server Redirection PDU in the connected
   session, then RDSTLS). Followed only after an NLA sign-in, at most twice per connection, only for a redirection of
   exactly that shape (load-balance info, user name, one-time password marked for RDSTLS, redirection GUID, target
   certificate; anything naming another computer, a domain or a smart card is refused with a card). The helper
   reconnects to the address it is connected to (never re-resolved) with the routing token, requests RDSTLS and
   accepts only RDSTLS, accepts only the certificate the PDU named (whole-DER pin, handshake signature verified; no
   trust card), then runs the RDSTLS exchange (MyXterm's code: IronRDP has none) and continues IronRDP's connection
   sequence with the handover's user name and no password. The one-time password and GUID stay in zeroizing buffers in
   the helper; nothing of the redirection reaches the app, the keychain or a log. FreeRDP-based servers set the Share
   Control PDU version on this PDU (`0x001A`), which IronRDP refuses; the helper decodes exactly that case itself, only
   after IronRDP failed. A redirection during the connection sequence (load balancing) is still refused.

## Alternatives considered
- Keep "Require NLA" as the default and offer TLS only when unticked: safer by default, but every xrdp session needs
  a manual change. The design review's condition instead: *Prefer* only together with the per-host record.
- Advertise GFX only after a server hung up for lack of it: a second connection and a second sign-in (lockout
  counters), decided by inferring the reason for a hang-up.
- A wrapper around the GFX channel to refuse an oversized ResetGraphics before allocation: tightens one allocation
  only, bypasses `ActiveStage`'s drain and damage handling; the process ceiling covers more.
- Own GFX implementation: IronRDP egfx 0.5 already implements and fuzz-hardens what is needed.

## Consequences
- xrdp signs in over TLS without NLA after one consent per host; GNOME Remote Desktop gets the graphics pipeline;
  Windows keeps NLA and now also uses GFX (with RemoteFX Progressive / ClearCodec / Planar instead of bitmaps).
- Not built then: H.264, clipboard, audio, drive redirection, RD Gateway, server redirection, multi-monitor.
- Shared folders (2026-12-25, PROTO-107): `ironrdp-rdpdr` 0.9.0 in the helper translates MS-RDPEFS into requests on the
  pipe; the app opens the files (`crates/rdp-folders`), as it does for the clipboard's. The helper sees drive names, never
  local paths. 0.9.0 is the newest version that fits the pinned `ironrdp-pdu` 0.11.0 and `ironrdp-svc` 0.10.0. What the
  crate would answer for a file request on its own is never used, and lengths are checked before it decodes.
- RD Gateway is still open (PROTO-106): `ironrdp-mstsgu` 0.1.0 is the only version that fits, and it makes its own TLS
  connection without MyXterm's certificate rules.
- Design review: RDP_TLS_GFX_R1 (review notes are kept outside the repository).

[MS-RDPEGFX]: https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-rdpegfx/

# ADR-0014: VNC in a tab: own RFB client, helper per tab, route and TLS policy

Status: **Accepted** · 2026-12-11 · feature PROTO-004 · builds on ADR-0009 (RDP in a tab) · reviews VNC_TAB_R1
(2026-11-28) and VNC-ARCH-R2 (2026-12-11)

## Context
VNC sessions open today in the operating system's viewer (macOS Screen Sharing, or whatever handles `vnc://`). The
owner wants them in a MyXterm tab, like RDP (PROTO-003), with the same safety rules. The servers this project's users
meet first are QEMU/libvirt consoles on lab KVM hosts (usually on the host's loopback, security None or a DES
password) and Linux desktops (TigerVNC, x11vnc, wayvnc). macOS Screen Sharing needs Apple's own Diffie-Hellman
security type (30) to sign in as an account.

Rust VNC client crates were surveyed on 2026-11-28. The closest one picks the security type itself (it takes None
whenever offered and falls back silently), has no VeNCrypt or TLS, hand-writes DES, has no Hextile or RRE, and
allocates a `Vec` per rectangle. Patching it would touch most of the crate.

Wire details below were checked against the community RFB specification (`rfbproto.rst`, read 2026-12-11) unless
marked otherwise; every test that depends on one cites it.

## Decision

1. **Scope of phase 1.** Lab VMs (QEMU/libvirt) and Linux desktops (TigerVNC, x11vnc, wayvnc).
   - Security types: None (1), VNC authentication (2), VeNCrypt 0.2 (19) with the X.509 subtypes X509None (260),
     X509Vnc (261), X509Plain (262).
   - Encodings: Raw, CopyRect, RRE, Hextile, ZRLE. Pseudo-encodings: Cursor, DesktopSize, LastRect,
     ExtendedDesktopSize, QEMU Extended Key Event. Bell.
   - **Apple Screen Sharing (Apple DH, type 30) is phase 1b**, after phase 1, with its own caps (prime and key
     ≤ 512 bytes, 2 ≤ g < p−1, 1 < y < p−1) and never for PROD (it sends the macOS account password to whoever is
     on the path). Phase 2: Tight + JPEG, clipboard, RSA-AES, ContinuousUpdates/Fence.
   - Phase 1 clipboard: ServerCutText is drained (≤ 1 MiB) and dropped; ClientCutText is never sent. Amended
     2026-12-13: classic cut text in Latin-1 both ways, behind a setting, and UTF-8 by the Extended Clipboard
     pseudo-encoding (point 16).
2. **Own client in three crates, the protocol in a helper process per tab.**
   - `crates/rfb` (`myxterm-rfb`): the sans-IO RFB core. Bytes in, actions out; no socket, no clock, no thread.
     Handshake and security-policy state machine, VNC authentication (RustCrypto `des`), VeNCrypt negotiation,
     decoders writing into a caller-owned framebuffer, client message encoders. `#![forbid(unsafe_code)]` and
     `#![deny(clippy::arithmetic_side_effects)]` (checked arithmetic in the source, because `overflow-checks` is a
     per-workspace profile key that silently disappears in another root, VNC-ARCH-R2 M10); the profile override
     stays as a second line. Inflate through `miniz_oxide` directly (safe Rust), chosen explicitly rather than by
     feature unification of `flate2`; `zlib-rs` only if the ZRLE benchmark misses its budget.
   - `crates/vnc` (`myxterm-vnc`): the app side, mirroring `myxterm-rdp`: the VNC pipe message set, `Sequence`,
     keysym table, card text. It never parses server bytes. **The app must not link `myxterm-rfb`** (CI:
     `cargo tree -p myxterm-desktop` has no `myxterm-rfb`).
   - `engines/vnc-engine` (`myxterm-vnc-engine`): one helper process per VNC tab: tokio TCP, the TLS upgrade through
     `myxterm-tlstrust` (scope `"vnc"`), the pipe loop. It is the only process that runs `myxterm-rfb` on server
     bytes. A process boundary is the only isolation that also covers abort, stack overflow and spins
     (RDP_EMBED_R1 B1). Built in the **main workspace and lockfile** (the crypto and TLS crate versions it needs are
     the same in both lockfiles today), with `-p myxterm-vnc-engine` so the app's feature set is not unified into
     it, and a `cargo tree -e features` check pinning what it links.
   - Crypto only from crates already in the graph: `des` (VNC auth), rustls via tlstrust (VeNCrypt X.509); phase 1b
     `aes`, `md-5` and a bignum crate (to be checked against the lockfile then). No new crypto code is written.
3. **Shared remote-display crate first.** The protocol-neutral app-side parts of `crates/rdp` move to
   `crates/remote-display` (`myxterm-remote-display`) before any VNC code, as its own PR: pipe framing primitives,
   the helper supervisor (generic over a `Protocol` trait), the bounded `Framebuffer` with `Damage`, and `Fit`.
   Dependencies stay `zeroize` and the Windows job crate (it is also compiled under the RDP helper's own lockfile).
   Each protocol keeps its message set, `Sequence`, cards, keyboard tables and security records. Follow-ups, each
   before the step that needs it:
   - before the VNC engine (step 3): the **helper-side** lifetime code (unbuffered stdin, the command thread that
     never blocks on a full queue, exit on EOF, PDEATHSIG, the allocation ceiling) moves out of the RDP engine into
     a shared helper module (the capped allocator in its own tiny crate, so `remote-display` stays
     `forbid(unsafe_code)`), plus a panic hook that aborts (VNC-ARCH-R2 M3);
   - with the VNC pipe (step 3): server text decoded as an escaped, capped `ServerText` newtype with no public
     constructor (sanitizing can't fail open), `escape` moved from tlstrust into `remote-display`, and a
     latest-wins slot in the reader for the cursor plus coalesced Bell (M4);
   - before the VNC view (step 5): the view split (`rdp_view.rs` → a protocol-neutral pane), after view-level tests
     for the RDP pane exist (VNC_TAB_R1 M6).
4. **Pipe protocol.** Same framing as RDP, its own message set and version. VNC's `Hello`/`HelloAck` have a different
   payload shape (version u16 + magic u32), so either helper fails to decode the other's hello; RDP's wire is not
   touched (byte fixtures in both crates). The parent checks the order of everything the helper says (`Sequence`):
   Start → Security (offered list, capped and numeric, and the choice) → **the app answers `Go`** → Tls (VeNCrypt
   X.509 only, certificate decision here) → NeedPassword (once, only if the chosen auth needs one, with the helper's
   nonce) → Connected (its route and auth must equal what this connection's policy allowed) → size, rects, cursor,
   and "refreshing" after a re-show. Anything else kills the helper and shows an error card.
5. **Two per-session settings, not one** (VNC-ARCH-R2 M1): **Route** (*Direct* or *Through SSH session X*) and
   **Require TLS** (tick: VeNCrypt X.509 required). The strip label, the allowed set and the PROD rule derive from
   both.
   - **Default for a new non-PROD session:** Route *Through SSH session* when a saved SSH session has exactly the
     same canonical host (no DNS lookup), pre-selected and shown by name; when several match, none is pre-selected
     and the user picks; never across environments. Otherwise Route *Direct*, Require TLS off. The choice is made in
     the editor, never at connect time; quick connects have no tunnel.
   - **Unencrypted** (direct, no TLS) shows a non-hideable red `UNENCRYPTED` in the identity strip, in text, from
     the moment the parent accepts `Security`, plus a first-connect card per identity (with a "don't show again for
     this host" tick, off by default).
   - **PROD never runs unencrypted.** PROD requires TLS, or a tunnel that is end to end, which for PROD means only a
     loopback literal target (`127.0.0.0/8`, `::1`, `localhost`) as seen from the SSH server.
   - **The VNC tab stays behind the experimental gate, off by default, until tab-side tunnels (step 6) exist**
     (VNC-ARCH-R2 M11), so the tunnel default never strands users. Until then a session whose Route is an SSH
     session opens in the system client, never by a direct dial. The `ssh -W` prototype (Windows handle
     inheritance, Win32-OpenSSH) moves to the front of the plan.
   - *Amended 2026-12-12 (review VNC-DEFAULT):* Built-in became the default VNC client before step 6, because the
     reasons for the gate no longer hold: the editor does not pre-select a tunnel Route (the pre-selection above is
     not built), so the default strands nobody; a tunnelled session never dials directly and opens in the system
     app with a note each time; every PROD effect is a tightening (a PROD session to a server without TLS now
     stops with "PROD needs encryption", whose card offers Edit session and states the way out, never a button
     around it; the editor warns when a PROD session is sent to the system app); and no released version wrote
     `vnc_client`, so nobody's stored choice changes. Before a release is tagged: a hand pass on Windows and Linux
     with the engine from a real package.
6. **The client's policy picks the security type, never the server's order, at two levels** (M5).
   - Outer list, within what the policy allows: VeNCrypt (19) > (1b: Apple DH) > VNC auth (2) > None (1).
     Inside VeNCrypt: X509Plain > X509Vnc > X509None, only subtypes both offered and allowed.
   - **Versions** (spec: 3.3, 3.7, 3.8; "3.5 … should be interpreted as 3.3"): major 3 with minor 3-6 → 3.3; minor
     7 → 3.7; minor 8 and above (Apple's `003.889` included) → 3.8. Our reply is always one of the three exact
     strings, never an echo. Below 3.3, major ≠ 3 (RealVNC 4.x/5.x) and `000.000` (repeater) are named refusals;
     anything that is not exactly `RFB ddd.ddd\n` is "not a VNC server". **When the version can't carry anything the
     policy allows (3.3 with TLS required, or 3.3 with neither None nor VNC auth allowed), refuse before sending our
     version line**, with one exception (review VNC-TUNNEL-R2, F2): for 3.3 the version line is sent and the 4-byte
     type word read, because a server locking a client out after failed attempts (TigerVNC) answers 3.3 and type 0
     whatever it speaks otherwise. Type 0 and its bounded reason are a refusal below the policy; any other word, a
     close, a read error or a timeout there is still the policy failure. Nothing else is ever sent.
   - **VeNCrypt only with RFB 3.8.** Version 0.2 only (a higher server version is answered with 0.2, 0.1 refused);
     version ack 0 = OK, subtype ack 1 = OK (spec); subtype count 0 is an error. Choosing 19 commits before the
     subtypes are known: if they hold no allowed X.509 subtype, the result is `VeNCryptNoX509`, zero bytes sent
     after it, and the card offers (only when the policy allows no-TLS and 2 or 1 was in the outer list) a
     non-default "Connect without TLS" that starts a new attempt whose allowed set excludes 19. Never automatic,
     never recorded as TLS-seen.
   - Refused outright with a typed error: VeNCrypt `Plain` (256), anonymous TLS (257-259, type 18), client
     certificates. A count-zero list with a reason (for example a lockout after failed passwords) is its own error
     kind: no automatic retry, and a remembered credential is not blamed.
   - The pixel format is set once with SetPixelFormat (32 bpp, depth 24, little-endian, true colour, shifts
     16/8/0); the server's native format (colour map included) does not matter. A FramebufferUpdate before our first
     FramebufferUpdateRequest was written is a protocol error.
7. **Downgrade memory** (VNC_TAB_R1 M3). Recorded only after a completed X.509 handshake whose certificate was
   accepted (OS trust or pin) **and** whose SecurityResult was OK; a failed record write is reported, not
   swallowed. A pin or a `tls-seen` record for the identity means TLS is required from then on, and the session's
   **Require TLS** tick is set so the state is visible (the Route is not touched). The app computes the allowed set
   (policy ∩ record) and sends it in the connect request; the core enforces it; the parent re-checks the choice at
   `Security`, before `Go`. Cleared only by a named action with a no-default confirmation; never for PROD. First
   contact is unprotected (stated in the docs).
   *Amended 2026-12-12 (VNC-UI-R4 M2):* the record is `vnc_security.txt`, one line `<via> <host>:<port> plain-ok|tls`
   (`-` for a direct route), monotone and failing closed; Require TLS is derived from it and shown locked in the
   editor, never written to sessions.toml at connect.
8. **Identity** = (the tunnel SSH session's host:port value read at connect time, or none; target host; port),
   with host strings canonicalised exactly as tlstrust's pin key does. It is used for the pin key, the downgrade
   record, the remembered-credential scope, the strip and the PROD close confirmation. Editing the tunnel's host
   is a new identity: nothing carries over.
9. **Credentials.** Two-phase as RDP: NeedPassword only after `Go` and, with TLS, after the certificate verdict.
   Each answer carries the helper's nonce and the app's generation; zeroizing buffers; never argv or environment;
   the core computes the DES response and wipes at once, storing nothing, and writes into a fixed-capacity
   zeroizing outbound buffer. VNC auth uses the first 8 **bytes** of the UTF-8 password (spec: truncated, padded
   with zeroes; bit order reversed per byte); the card says so when the password is longer. X509Plain credentials
   are refused, never cut, above the cap. Remember: only for VNC auth or X509Plain, off by default, stored after a
   successful SecurityResult, never auto-used on a direct connection without TLS unless the credential carries the
   vault's "may be sent unencrypted" flag, never offered for PROD without TLS. A SecurityResult without TLS is
   unauthenticated: the Remember text says a password used on such a route is exposed to anyone on the path.
   - *Amended 2026-12-13 (Remember password in the tab)*:
     - *Scope*: a remembered VNC password is an identity credential of the vault, scoped to exactly one string,
       `vnc[@via-host:port]/host:port`: the pin scope of point 8, `/`, then the server (lower-cased as the pin key
       spells it, an IPv6 literal in brackets). The vault releases it only through `release_identity` for that
       string, compared byte for byte; no host credential answers a VNC identity (not one for the same name, not
       an any-host or `*` one) and the VNC credential answers no host. Two tunnels to the same `127.0.0.1:5900`
       are two identities; a via or host that can't be part of the key gets no Remember and no saved password.
     - *One table* (`policy::remember`, a table test over every route, security type, certificate verdict, PROD
       and saved, no default arm): offered, unticked, for VNC auth, X509Vnc and X509Plain on a saved session.
       *Encrypted* is TLS with a certificate this computer trusts or the pinned one, or (without TLS) an SSH tunnel
       that ends on the VNC server's own machine (for PROD only a loopback literal target, as point 5 says). Not
       offered with TLS but no verdict, for an unsaved connection, and never for PROD without encryption. Not
       offered after "Trust once" either: a certificate trusted for one connection authenticates nobody, so a saved
       password is then sent only on the user's Sign in and released as the route without TLS allows (encrypted
       through a tunnel that ends on the VNC server's machine; otherwise nothing for PROD, and off PROD only a
       credential marked "May be sent unencrypted"). On an unencrypted route the card adds a second tick, "May be
       sent unencrypted", with the DES warning; nothing is stored unless both are ticked, and that tick is the
       vault's flag the release checks.
     - *Stored* only after `Connected` of the attempt the password was typed in, through the vault's held-secret
       flow as RDP does; a wrong password, Cancel, a certificate card, a helper exit or a timeout wipes it.
     - *Auto-use*: the saved password answers a question by itself at most once per attempt, bound to the
       attempt and the question's nonce; never on PROD (the card shows "Use the saved password" ticked and Sign
       in focused: one Enter), never after "Trust once", never when the session's identity changed, never when the
       vault refuses (the card says why and asks).
     - *Refused*: a failed SecurityResult answering the response made with the saved password marks it refused
       for this run (a lockout, a drop or a timeout does not) and ends with Reconnect (focused), "Forget saved
       password" and Close: the tab never tries again, because repeated failures lock VNC servers. "Update the
       saved password" writes the new secret only through `replace_identity_password`, the same byte-exact
       identity check, after the next successful sign-in, and only where Remember would store (offered by the
       table; the vault refuses an unencrypted channel unless the credential carries "May be sent unencrypted",
       and refuses PROD there). Remember on a session that already has a password for this identity updates it
       the same way instead of adding a second one. Forget removes the credential when no other saved session
       uses it, otherwise only unassigns it from this session.
     - The password, the DES response and the identity string are never logged, shown or exported.
     - *Residual*: VNC auth through a tunnel or in the clear does not authenticate the server. Whoever answers
       gets a DES challenge response, which is enough to recover a password of at most 8 bytes offline. Through a
       tunnel that ends on the VNC server's machine "whoever answers" is limited to that SSH host, which is why the
       table counts it as encrypted; on a plain direct route it is anyone on the path, which is why auto-use there
       needs the explicit "May be sent unencrypted" tick. The via part of the identity is the SSH session's host
       as typed, so an alias re-pointed in `~/.ssh/config` keeps the identity (as for the certificate pins); the
       SSH host key is the check there.
10. **Untrusted server data and limits.** The VNC_TAB_R1 M4 table is adopted as written (framebuffer default cap
    3840x2160, hard 8192x4320 pixels; per-update decoded area ≤ 4 × framebuffer and a cap on rects per update,
    zero-area ones included, for LastRect streams; rect maths checked; RRE/Hextile/ZRLE limits; cursor ≤ 256x256;
    strings ≤ 4 KiB read, 300 shown; cut text drained up to 1 MiB; one deadline per handshake stage, not counting
    time spent on cards; a helper memory ceiling). A size change inside an update is validated against the cap and
    rate-limited, the remaining rects are checked against the new size. Each row is a test. **Nothing from the
    server** reaches the strip, tab title, window title, notifications, recent lists, accessibility labels or logs;
    the desktop name appears only under Details. Sizes are the only server values in the strip.
11. **Behaviour that touches other people's screens.** `shared = 1` always (cannot be turned off for PROD; the UI
    can't know whether others are watching). Remote resize (SetDesktopSize) is a per-session option, off by default,
    never in observe mode; the default is scale-to-fit (VNC_TAB_R1 M5). No pointer or key event before the pane is
    focused (and, for PROD, armed). Pressed keys are tracked as physical key → keysym sent and released with the same
    keysym on focus loss, capture release, hide, card and disconnect (M8). **Ctrl+Alt+Del is in a "Send keys" menu,
    not a strip button**: it reboots a Linux console; PROD confirms with the host name; disabled in observe mode and
    while unfocused (VNC-ARCH-R2 M7).
12. **Idle, hidden and dead connections.** VNC is pull-based: a visible tab keeps one incremental update request
    outstanding; a hidden tab sends none; showing it again sends one full request with a deadline, and until its
    first rect the pane is marked "refreshing" and sends no input; expiry is an Ended card. The helper's socket has
    `SO_KEEPALIVE` with short intervals (kernel timers, so idle stays 0 %); a tunnel's ssh gets
    `ServerAliveInterval` (VNC-ARCH-R2 M8).
13. **Tunnels** (step 6, both protocols, VNC_TAB_R1 B1/M1). The app spawns `ssh -W host:port` through the saved SSH
    session (keys and agent only, `BatchMode`) and hands its stdio to the helper; there is no loopback listener, the
    helper never gets `SSH_AUTH_SOCK` and never knows the real address, and nothing ever falls back to a direct dial.
    The app relays ssh's stdio to the helper as counted frames with a credit window both ways; the request carries
    no address (`Transport::Relay`). Identity and PROD follow the path (point 8; a pin or record taken through a
    tunnel is keyed by the via, `vnc@<via host>:<port>`, and never applies to a direct tab).
    - *What `ssh -W` does* (probe on ubuntu-24.04 and 22.04, macOS and two Windows runners, 2026-12-12): binary
      stdio is clean both ways on every OS; normal close exits 0 with empty stderr. Status 0 does **not** prove a
      clean forward: on Windows a refused or unreachable target exits 0 (after ~2 s and ~21 s), and on Unix SIGTERM
      exits 0. On Linux and macOS an unreachable target never exits. "Forwarding prohibited" and "target refused"
      print the same line (`stdio forwarding failed`). The `-J` child gets none of our `-o` options and not `-i`; it
      reads the user's config, known_hosts and default keys, and on Windows it can add host keys to the user's
      known_hosts. Killing only the parent leaves the `-J` child behind on Windows. Not run: an OpenSSH 8.1 client
      (Windows 10). Windows throughput ~10 MiB/s, enough for VNC.
    - *So the app decides tunnel endings* from two facts, whether a server byte has arrived and whether the tab is
      already ending, never from ssh's status alone: status 0 with no server byte is "the tunnel reached no VNC
      server", not the helper's "closed before connected"; the status after our own kill is never read. A 30 s
      first-byte timer is mandatory (TERM, then KILL). ssh's stderr is classified by whole fixed lines and shown only
      under Details; status 255 with empty stderr is "SSH server unreachable".
    - *Jump chains*: refused in the tab on Windows and in the portable layout (the `-J` child would use the user's
      known_hosts, not MyXterm's); elsewhere allowed with the stated limit that hops follow the user's ssh config.
      A generated `-F` file that the `-J` child also reads is the follow-up for both tunnel runners.
    - *Kill*: ssh runs in its own process group (Unix) or a job object with kill-on-close (Windows); a test per OS
      proves no grandchild survives.
    - *As built* (2026-12-12): the app checks the via session after the PROD arm (missing, not SSH, proxied, or a
      jump chain where it is refused: a card, nothing spawned), then spawns ssh, then the helper with
      `Connect{Relay}`; one ssh per attempt, and Reconnect starts a new one only after the old one is gone. The tab
      is PROD when the VNC session or its tunnel session is PROD. Disconnect: the helper's goodbye (key releases) is
      relayed until its output ends or 2 s, then ssh's stdin closes, 500 ms, TERM, 2 s, KILL, all off the UI thread.
      Closing the tab or quitting stops ssh at once (no shared 500 ms budget at quit yet), so key releases can be lost
      there. A helper that breaks the wire rules (past the window, an ack for nothing, wire frames without a relay)
      ends through its normal exit (`Closed`), not a separate "bad frame" status; the tab ends either way.
    - *Jump hops, corrected wording* (VNC-TUNNEL-R2 S4): the tab's own ssh never writes known_hosts. A jump hop is run
      by ssh itself and follows the user's ssh configuration: host keys from `~/.ssh/known_hosts` (which ssh may
      extend for hosts it already trusts), default keys, the user's config. Residual: with a jump chain, a hop can
      choose which tunnel card appears (its stderr is classified with the rest); the "host key not trusted" card
      then says "or for one of its jump hosts".
    - *Not built in step 6*: the `ssh -G` check of a hostile user config; the shared 500 ms budget at app quit.
      The system-client launcher now also opens a VNC session as PROD when its tunnel session is PROD; RDP keeps
      its own rule.
14. **Identity strip and cards** (VNC-ARCH-R2 §5): the security plate shows the negotiated route and security from
    `Security` on (`UNENCRYPTED`, `SSH tunnel`, `SSH to <via>, then UNENCRYPTED`, `TLS · X.509 (checking)`, `TLS ·
    X.509`), text and icon, never colour alone; in a narrow pane the buttons, then the size, then the auth plate go
    first, never PROD, host or the security plate. "No password" is a warning only on a direct route. Observe mode
    is a text plate. The local cursor overlay is clipped to the remote image and hidden while a card shows. Cards are
    drawn in place of the image: connecting, first unencrypted connect, password (states the transport), certificate
    first use (says what is sent; for X509Plain that the server receives the password itself; Cancel, Trust once,
    Always trust for this host and port), certificate changed, downgrade stop (Disconnect first, then a TLS-only
    Reconnect), a refusal below the policy (an RFB 3.3 server that only refuses, as a lockout does; the session
    stays TLS-only, point 6), policy refusal (incl. VeNCrypt without X.509, Apple-only, RealVNC versions), tunnel
    not yet built ("Edit session"), failure/ended (lockout, not a VNC server, desktop over the cap, refresh
    deadline, tunnel died). Every card has a defined initial focus and tab order.

15. **The helper process** (step-3 gate VNC-ENGINE-R3, 2026-12-12).
    - *Lifetime code is shared, not copied*: `crates/helper` (`myxterm-helper`, safe Rust, no tokio, never in the
      app's tree) holds the stdin command thread and its exit sequence (Disconnect flag before queueing, a full
      queue retried for 2 s then the session given up, EOF → channel closed, 500 ms, abandon, 2 s, exit), the exit
      codes, core dumps off before stdin is read (Unix `RLIMIT_CORE = 0`, Linux `PR_SET_DUMPABLE = 0`), Linux
      `PR_SET_PDEATHSIG`, a panic hook that prints only the location and ends the process, the frame-strip writer and
      the nonce helper. The memory ceiling is `crates/alloc-cap` (`myxterm-alloc-cap`, the helpers' only `unsafe`),
      whose limit is a constructor argument, so it holds from the first allocation. The RDP engine uses both.
    - *Certificates as RDP*: an untrusted or changed certificate ends the attempt (`CertUntrusted`, `CertChanged`
      are terminal; tlstrust is unchanged and never fails open). After "Trust" the app starts a new helper whose
      allowed set is the old one ∩ TLS-only, with the pin; only `crates/vnc` builds that request. A successful TLS
      handshake reports the certificate's SHA-256 (for Details and the `tls-seen` record of point 7). Two
      connections on first use; whether servers that exit after one client (x11vnc without `-forever`) or count
      aborted handshakes need a same-connection decision is checked in step-7 interop and would get its own review.
    - *One tokio current-thread runtime and one `select!` loop* over the socket (`tokio-rustls` after StartTLS), the
      command queue and timers, with cancel-safe arms only. The socket is read during the Go and password waits
      (a byte is the core's `UnexpectedData`; a close is reported at once). Every socket write has a deadline.
      Strips are written to stdout from the loop: a slow app slows the server down.
    - *Pull pacing*: at most one request outstanding while visible, none while hidden; empty updates back off; a
      re-show sends one full request, marks the pane refreshing under an epoch and ends with `Refreshed`; resizes
      are rate-limited in the helper (the core has no clock). Bell and dropped clipboard text are coalesced in the
      helper and in the app's reader.
    - *Input*: dropped before `Connected`, while hidden and while refreshing; pointer clamped to the current canvas
      and moves coalesced; held keys (at most 64) and pointer buttons are released on hide, Disconnect, stdin EOF and
      failure. Residual: after an abort or a kill nothing is released. `TCP_NODELAY` and `SO_KEEPALIVE` are set.
    - *Canvas*: kept in the helper (CopyRect needs it); its size is capped by area as well as by side; a resize
      inside an update resets the damage collected so far.
16. **Clipboard text** (2026-12-13). Classic RFB cut text (rfbproto.rst "ServerCutText", "ClientCutText"), Latin-1
    only; the Extended Clipboard pseudo-encoding (UTF-8) was added the same day (amendment at the end of this
    point). Settings > Remote desktop >
    "Clipboard in VNC tabs", default on, read when a connection starts; it travels in the connect request (pipe
    VERSION 3), and with it off the helper drains and counts server text as in phase 1 and sends none.
    - *Local to remote only on an explicit act*: the paste chord in the captured, focused tab or "Send clipboard
      text" in the strip menu, never on focus, capture or a change of the local clipboard. One pure function
      (`myxterm_vnc::clipboard::may_send`) decides: connected, input on (never in view-only), the clipboard on, and
      for PROD multi-line text a second paste press within 5 s, as RDP. PROD on a route with an unencrypted leg
      sends nothing. `Sequence` refuses the command outside `Connected` or with the clipboard off. The text goes
      before the chord's keys, in one ordered queue. Text the remote copied, or the text sent last, is not sent
      again (echo guard); the guard ends as soon as the remote's clipboard changes (it copies again, or a paste
      sends other text) and with the connection.
    - *Remote to local*: on an encrypted route (TLS verified or pinned, or an SSH tunnel to the VNC server's own
      loopback) the text goes on the OS clipboard when the tab has the keyboard and had input in the last 3 s; on a
      route with an unencrypted leg only within 3 s of a copy chord in the tab. Otherwise the tab holds the latest
      text for "Copy remote text". A PROD tab whose route has an unencrypted leg only ever holds it. "Trust once"
      counts as encrypted here: the attempt is pinned to the certificate the user accepted. Held text is wiped on
      disconnect, a new attempt and close, and never logged.
    - *Text*: anything above U+00FF sends nothing (a notice says why). CRLF and CR become LF, text ends at the first
      NUL, C0 controls other than TAB and LF, DEL and C1 are removed both ways, and an empty result is no text. The
      app re-checks every helper report against these rules.
    - *Caps*: server text up to 1 MiB (the core's cap; larger ends the session), kept in one buffer the helper
      makes at connect and only with the clipboard on, so the update path still allocates nothing; it reaches the
      app as at most 2 MiB of UTF-8, inside the 4 MiB event frame. Text to the server is capped at 16 KiB, not
      1 MiB: the helper's command frame is 20 KiB and no cap was raised for this. The core's fixed outbound buffer
      is used only in the handshake; after it, the helper's write buffer is sized once so a ClientCutText never
      makes it grow, and it is wiped after the text is written.
    - *macOS*: with the clipboard on, ⌘C, ⌘X and ⌘V go as Ctrl, through the chord mapping RDP tabs use
      (`remote_view::capture::clipboard_chord`); the copy and paste rules shared with RDP live in
      `remote_view::clipboard`.
    - *Amended 2026-12-13: UTF-8 by the Extended Clipboard pseudo-encoding* (rfbproto.rst "Extended Clipboard
      Pseudo-encoding"; what we rely on and how we read the spec: `docs/protocols/rfb-extended-clipboard.md`). With
      the clipboard on, SetEncodings lists the pseudo-encoding last; with it off it is absent and a negative length
      stays fatal. Pipe VERSION 4: the app's text names its wire (classic or extended), the app may ask for the
      remote's text (`ClipRequest`), and the helper reports the server's caps once, every clipboard change without
      text (`RemoteClipboard`: no text, available, too large) and a lapsed offer.
      - *Caps*: the server's first caps decide; later ones are parsed and ignored. Our caps go once, in reply: text
        only, request, notify and provide, text size 0. No peek: a peek would make the local clipboard's state leave
        by itself. Size 0 is the pull model: the server's text stays there until rule A3 below would write it or the
        user clicks "Copy remote text". Nothing extended is sent before the server's caps.
      - *Outgoing*: one table (`myxterm_vnc::clipboard::route`) used by the app to choose and by the helper to check:
        a provide when the server takes text of this size, else a notify answered by one provide on the server's
        request within 10 s (the text is kept that long, then wiped and the offer withdrawn with an empty notify),
        else classic Latin-1, else nothing with the Latin-1 notice. The offer is also wiped on hide, newer text,
        any clipboard news from the server and the end. A provide is one stored zlib block: no compressor in the
        helper. The 16 KiB cap stays, counted in UTF-8 bytes.
      - *Incoming*: provides are inflated into the buffer made at connect (no allocation while decoding), at most
        the declared size, never past the text: other formats are never inflated; compressed data over 1 MiB or
        text over 1 MiB is drained and reported too large without ending the session. Text is cut at the first
        NUL, must be valid UTF-8 (otherwise no text), then cleaned as above.
      - *Echo and clear*: every change of the server's clipboard, with or without text, ends the echo guard and the
        hold. "The remote holds text" is asked for at once under rule A3, otherwise "Copy remote text" asks (a
        local act, in view-only and PROD too); its answer is written within 10 s of the click, else a notice.
        Unasked text the server sends by itself gets no privilege: rule A3 at arrival.
      - *Residual*: on a server with only the classic clipboard, a copied image sends nothing, so the tab cannot
        tell that the remote's clipboard changed and the echo guard stays until the remote copies text or a paste
        sends other text.

## Consequences
- More code of our own (the handshake, five decoders, VeNCrypt and their tests: re-estimated after the handshake
  PR) in exchange for caller-side policy, in-place decoding, VeNCrypt and fuzzable parsing.
- A second helper binary to package and sign next to `myxterm-rdp-engine` (zip, tar.gz and .app today; deb, rpm,
  AppImage and MSI are open for both).
- Residuals: on the TLS path the certificate verdict comes from the helper, which has parsed the server's version
  and security list before it; rustls keeps plaintext (X509Plain credentials) in its own buffers until encrypted.
- macOS users of Screen Sharing need phase 1b; until then type 2 (if the Mac offers it) or the system client.
- Users see the VNC tab only once tunnels in a tab exist (step 6); until then VNC opens in the system client as today.

## Delivery order
1. Extract `crates/remote-display` (RDP behaviour and tests unchanged). 1b. `ssh -W` prototype on all three OSes.
2. `crates/rfb` core: handshake and policy state machine first (with the `Go` gate, consumed-byte hand-off,
   `start_tls(pending)`, poison-on-error, stages), then VNC auth vectors, VeNCrypt, decoders, each with
   split-invariance and hostile-input tests and a fuzz target.
3. Shared helper lifetime crates (`crates/helper`, `crates/alloc-cap`, RDP switched to them), then `crates/vnc`
   (after a second review of its message set), then `engines/vnc-engine` (point 15). 4. keysyms and pointer.
5. View split, `vnc_view.rs` and the session editor. 6. Tunnels. 7. CI interop (TigerVNC, x11vnc, QEMU on
   `ubuntu-24.04`), fuzz in CI, UI gate. (The experimental gate was lifted before step 6; see point 5.)
   Step 7 as built (2026-12-13): workflow `vnc-interop` drives the engine through the interop harness
   (`crates/vnc/examples/vnc_snapshot.rs`: the tab's `Session`/`Sequence`, `ssh -W` runner and relay) against
   TigerVNC Xvnc (None, VncAuth right and wrong password, X509Vnc untrusted then trusted, TLSVnc only refused,
   Require TLS against None refused after the version line) and x11vnc (`-rfbauth`), plus typing into an xterm;
   through `ssh -W` to a loopback sshd: None, VncAuth and X509Vnc, a target where nothing listens ("The tunnel
   reached no VNC server" before the 30 s timer) and an unknown host key. The RFB fuzz target runs in
   `security.yml`. Not yet: QEMU's VNC server, the UI gate.

## Reviews
- Design review VNC_TAB_R1 (2026-11-28): plan review; its blocker and majors are folded into points 5-13.
- Design review VNC-ARCH-R2 (2026-12-11): architecture gate before protocol code; B1-B2 (handshake API) and M1-M11
  adopted in points 2-14 and the delivery order.
- Design review VNC-ENGINE-R3 (2026-12-12): gate before the helper process; B1 (certificate decision on the same
  connection did not exist in tlstrust) and B2 (a blocking network thread cannot send input while it waits) and
  majors M1-M9 adopted in point 15 and the delivery order.
- Design reviews VNC-TUNNEL-R1 and R2 (2026-12-12): the relay, path-aware identity and PROD rule, the ssh argv and
  lifetime rules; round 2 after the `ssh -W` probe changed the ending rules, the timer, jump chains and the kill
  rule (point 13), and decided that a lockout below the policy is read as a refusal (point 14). Review notes are
  kept outside the repository.

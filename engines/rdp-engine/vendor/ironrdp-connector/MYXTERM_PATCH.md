# Vendored ironrdp-connector 0.12.0 (crates.io), MIT OR Apache-2.0

Unchanged from the published crate except `src/connection.rs`, which carries upstream commit
905c28b3a4e67b15fac274c5d808ef3cef0eb813 (Devolutions/IronRDP#2128, fixes Devolutions/IronRDP#1629):
answer Auto-Detect Requests that arrive on the MCS message channel after the connect-time phase
(licensing, capabilities exchange, finalization) instead of failing to decode them.

Applied with `patch -p1`, no conflicts. Delete this directory and the `[patch.crates-io]` entry in
`engines/rdp-engine/Cargo.toml` once a released ironrdp-connector contains the commit.

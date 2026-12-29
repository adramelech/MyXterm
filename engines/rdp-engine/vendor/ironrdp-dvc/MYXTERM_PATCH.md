# Vendored ironrdp-dvc 0.11.0 (crates.io), MIT OR Apache-2.0

Unchanged from the published crate except `DrdynvcClient::process_data` in `src/client.rs`: data for a channel that isn't
open is dropped. The published crate ends the connection ("access to non existing DVC channel"). Windows Media Player on the
remote computer makes the server send data on a video channel that this client declined, so starting a video closed the
desktop (BUG-227). The data is not looked at and nothing is kept. The upstream oversized-message handling is preserved.

Not reported upstream yet. Delete this directory and its `[patch.crates-io]` entry in `engines/rdp-engine/Cargo.toml` once a
released ironrdp-dvc does the same.

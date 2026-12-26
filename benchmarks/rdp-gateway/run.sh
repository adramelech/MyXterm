#!/usr/bin/env bash
# What a Remote Desktop Gateway's tunnel costs (PROTO-106): throughput and one key press in memory, then the time a key
# waits during a folder copy on a line of 2 Mbit/s, direct and through the tunnel. No server is needed.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)/engines/rdp-engine"
cargo test --release --locked --test gateway_bench -- --ignored --nocapture
cargo test --release --locked --bin myxterm-rdp-engine key_latency -- --ignored --nocapture

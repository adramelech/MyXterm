#!/usr/bin/env bash
# What the Mosh-compatible client costs (PROTO-112): time for one screen, bytes and packets in an hour, a paste on slow
# lines, then real tabs against a fake server in a process of its own: processor time, turns of the loop and memory of
# 1, 10 and 100 idle tabs, and of tabs whose host is gone. No server is needed. About 8 minutes.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
cargo test --release --locked -p myxterm-mosh --all-features --lib -- --ignored --nocapture --test-threads 1 measure
cargo test --release --locked -p myxterm-moshterm --lib -- --ignored --nocapture --test-threads 1 measure

#!/usr/bin/env bash
# The vendored GPUI backend for Linux, third_party/gpui_linux: `check` (CI) or `diff`. See gpui_backend.sh.
exec "$(dirname "${BASH_SOURCE[0]}")/gpui_backend.sh" gpui_linux "$@"

#!/usr/bin/env bash
# The vendored GPUI backend for Windows, third_party/gpui_windows: `check` (CI) or `diff`. See gpui_backend.sh.
exec "$(dirname "${BASH_SOURCE[0]}")/gpui_backend.sh" gpui_windows "$@"

#!/usr/bin/env bash
# The vendored gpui_macos in third_party/gpui_macos = crates/gpui_macos of Zed at the revision in
# gpui_macos.env + third_party/gpui_macos/myxterm.patch + three files of ours (LICENSE-APACHE: Zed's root licence
# at that revision, upstream has a symlink to it; MYXTERM_PATCH.md; myxterm.patch). See
# third_party/gpui_macos/MYXTERM_PATCH.md.
#
#   scripts/vendor/gpui_macos.sh check   CI: rebuild the copy from upstream + patch and fail on any drift
#   scripts/vendor/gpui_macos.sh diff    regenerate myxterm.patch from the edited copy (after changing the patch)
#
# Re-vendoring for a new gpui revision: change ZED_REV here and in apps/desktop/Cargo.toml, copy the new upstream
# crate over the copy (keeping our three files), re-apply myxterm.patch by hand, run `diff`, then `check`.
# Needs: git, diff, cmp. Fetches only that one directory (sparse, blob-filtered, depth 1).
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
dest="$root/third_party/gpui_macos"
# shellcheck source=gpui_macos.env
source "$root/scripts/vendor/gpui_macos.env"
ours=(LICENSE-APACHE MYXTERM_PATCH.md myxterm.patch)

die() { echo "gpui_macos.sh: $*" >&2; exit 1; }

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

# → $work/a (the pristine crate, without the licence symlink) and $work/LICENSE-APACHE
fetch() {
  local repo="$work/repo"
  git init -q "$repo"
  git -C "$repo" remote add origin "$ZED_REPO"
  git -C "$repo" sparse-checkout set --no-cone /crates/gpui_macos/ /LICENSE-APACHE
  git -C "$repo" fetch -q --depth 1 --filter=blob:none origin "$ZED_REV"
  git -C "$repo" -c advice.detachedHead=false checkout -q FETCH_HEAD
  [ "$(git -C "$repo" rev-parse HEAD)" = "$ZED_REV" ] || die "fetched $(git -C "$repo" rev-parse HEAD), not $ZED_REV"
  cp -R "$repo/crates/gpui_macos" "$work/a"
  rm -f "$work/a/LICENSE-APACHE"
  cp "$repo/LICENSE-APACHE" "$work/LICENSE-APACHE"
}

# Copies the vendored tree without our own files to $work/b.
ours_stripped() {
  mkdir -p "$work/b"
  (cd "$dest" && tar -cf - --exclude ./LICENSE-APACHE --exclude ./MYXTERM_PATCH.md --exclude ./myxterm.patch .) |
    (cd "$work/b" && tar -xf -)
}

case "${1:-}" in
  check)
    for f in "${ours[@]}"; do [ -f "$dest/$f" ] || die "third_party/gpui_macos/$f is missing"; done
    # Every gpui pin in the app must be the revision this copy was taken from.
    pins="$(grep -o 'zed-industries/zed", rev = "[0-9a-f]*"' "$root/apps/desktop/Cargo.toml" | sed 's/.*rev = "\(.*\)"/\1/' | sort -u)"
    [ "$pins" = "$ZED_REV" ] || die "apps/desktop/Cargo.toml pins gpui at '$pins', the copy is from $ZED_REV"
    grep -q "rev = \"$ZED_REV\"" "$dest/Cargo.toml" || die "third_party/gpui_macos/Cargo.toml does not use $ZED_REV"
    fetch
    cmp -s "$work/LICENSE-APACHE" "$dest/LICENSE-APACHE" || die "third_party/gpui_macos/LICENSE-APACHE differs from upstream"
    git -C "$work/a" apply --check -p1 "$dest/myxterm.patch" || die "myxterm.patch does not apply to upstream $ZED_REV"
    git -C "$work/a" apply -p1 "$dest/myxterm.patch"
    ours_stripped
    if ! diff -r "$work/a" "$work/b" >"$work/drift.txt"; then
      cat "$work/drift.txt" >&2
      die "third_party/gpui_macos differs from Zed $ZED_REV crates/gpui_macos + myxterm.patch (above)"
    fi
    echo "third_party/gpui_macos = Zed $ZED_REV crates/gpui_macos + myxterm.patch: OK"
    ;;
  diff)
    fetch
    ours_stripped
    # --no-prefix with directories named a and b gives a/… b/… paths (git apply -p1).
    (cd "$work" && git diff --no-index --no-prefix --no-color a b >"$work/p.patch") || true
    mv "$work/p.patch" "$dest/myxterm.patch"
    echo "wrote third_party/gpui_macos/myxterm.patch ($(grep -c '^diff --git' "$dest/myxterm.patch") files)"
    ;;
  *)
    sed -n '2,13p' "$0"
    exit 2
    ;;
esac

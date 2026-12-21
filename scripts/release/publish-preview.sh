#!/usr/bin/env bash
# Publishes the packages of one main build as the GitHub pre-release `preview-<short sha>` and keeps only the
# newest $KEEP preview pre-releases (older ones are deleted together with their tags). Run by job `publish-preview` in
# .github/workflows/release-build.yml after every package, the MSIX check and SHA256SUMS succeeded.
#
#   publish-preview.sh <dist dir>        needs GH_TOKEN (contents: write), GITHUB_REPOSITORY, GITHUB_SHA, a full clone
#   DRY_RUN=1 publish-preview.sh <dir>   prints the title, the notes and what it would delete; changes nothing
#                                        (a read-only token is enough; the package checks still run)
#
# Only releases that are pre-releases AND tagged preview-<hex> are ever created, edited or deleted here; stable
# releases, v* tags and drafts of other tags are never touched. No latest.json is attached, so the in-app updater
# (which only trusts signed metadata, docs/architecture/UPDATE_SYSTEM.md) never offers these builds.
set -euo pipefail

dist=${1:?usage: publish-preview.sh <dist dir>}
repo=${GITHUB_REPOSITORY:?}
sha=${GITHUB_SHA:?}
keep=${KEEP:-5}
dry=${DRY_RUN:-0}
short=${sha::7}
tag="preview-${short}"
date=$(date -u +%Y-%m-%d)
pattern='^preview-[0-9a-f]{7,40}$'

run() { if [[ "$dry" == 1 ]]; then echo "DRY RUN: $*"; else "$@"; fi; }

# ---------- 1. the complete package set, nothing else ----------
cd "$dist"
# The macOS archive says what is true of its build: SIGNED.txt when the app was signed with the Developer ID and
# notarized (release-build.yml, docs/release/SIGNING.md), UNSIGNED.txt otherwise (no secrets, e.g. a fork). The title
# says "signed" only when every macOS archive (Apple silicon and Intel) is.
mac_signed=0
for z in myxterm-macos-*.zip; do
  [[ -f "$z" ]] || continue
  if unzip -l "$z" | grep -c '/SIGNED\.txt$' > /dev/null; then
    [[ "$mac_signed" == 0 ]] && mac_signed=1
  else
    mac_signed=-1
  fi
done
if [[ "$mac_signed" == 1 ]]; then
  title="Preview ${short} (${date}, test build; macOS signed and notarized)"
else
  title="Preview ${short} (${date}, unsigned test build)"
fi
test -f SHA256SUMS || { echo "::error::no SHA256SUMS"; exit 1; }
sha256sum -c SHA256SUMS
# Only the files SHA256SUMS lists are published (drops latest.json, logs or anything else the run uploaded).
files=()
while read -r _ f; do files+=("${f#\*}"); done < SHA256SUMS
for f in *; do
  [[ "$f" == SHA256SUMS ]] && continue
  printf '%s\n' "${files[@]}" | grep -cxF -- "$f" > /dev/null || { echo "not a release file, left out: $f"; rm -rf -- "$f"; }
done
# Linux 8 (x86_64 4, aarch64 4) + macOS 4 (Apple silicon 2, Intel 2) + Windows 2: one missing package means no
# preview at all.
want=(
  "myxterm-windows-x86_64-${tag}.zip"
  "myxterm-windows-x86_64-${tag}.msi"
  "myxterm-macos-arm64-${tag}.zip"
  "myxterm-macos-arm64-${tag}.dmg"
  "myxterm-macos-x86_64-${tag}.zip"
  "myxterm-macos-x86_64-${tag}.dmg"
  "myxterm-linux-x86_64-${tag}.tar.gz"
  "myxterm-linux-aarch64-${tag}.tar.gz"
)
for f in "${want[@]}"; do test -f "$f" || { echo "::error::missing $f"; exit 1; }; done
# One line: scripts/website/generated.py counts the packages from this list and the one above.
for g in 'myxterm_*_amd64.deb' 'myxterm-*-1.x86_64.rpm' 'MyXterm-*-x86_64.AppImage' 'myxterm_*_arm64.deb' 'myxterm-*-1.aarch64.rpm' 'MyXterm-*-aarch64.AppImage'; do
  # shellcheck disable=SC2086
  [[ $(compgen -G "$g" | wc -l) -eq 1 ]] || { echo "::error::expected exactly one $g"; exit 1; }
done
if [[ ${#files[@]} -ne 14 ]]; then echo "::error::SHA256SUMS lists ${#files[@]} files, expected 14"; exit 1; fi
ls -l
cd - > /dev/null

# ---------- 2. notes: commits since the previous preview of main ----------
# Published preview pre-releases, newest first: "<published_at>\t<tag>\t<id>".
previews() {
  gh api --paginate "repos/${repo}/releases?per_page=100" \
    --jq ".[] | select(.prerelease and (.draft | not) and (.tag_name | test(\"${pattern}\"))) | [.published_at, .tag_name, (.id | tostring)] | @tsv" \
    | LC_ALL=C sort -r
}
list=$(previews)
prev=""
while IFS=$'\t' read -r _ t _; do
  [[ -z "$t" || "$t" == "$tag" ]] && continue
  # The newest earlier preview whose commit is on this history (hand-made previews of other branches are skipped).
  if git rev-parse -q --verify "refs/tags/${t}^{commit}" > /dev/null && git merge-base --is-ancestor "refs/tags/${t}" "$sha"; then
    prev=$t; break
  fi
done <<< "$list"
if [[ -n "$prev" ]]; then
  range="${prev}..${sha}"; since="Changes since \`${prev}\`"
  # -n, not | head: head closing the pipe kills git log with SIGPIPE (exit 141 under pipefail) past 200 commits.
  log=$(git log --no-merges -n 200 --format='- %h %s' "$range")
else
  since="Latest changes (no earlier preview of \`main\` found)"
  log=$(git log --no-merges --format='- %h %s' -n 30 "$sha")
fi
# "@name" in a commit subject must not notify anyone: a zero-width space after every "@".
zwsp=$(printf '\342\200\213')
log=$(printf '%s\n' "$log" | sed "s/@/@${zwsp}/g")
[[ -n "${log//[[:space:]]/}" ]] || log="- (no new commits besides merges)"

if [[ "$mac_signed" == 1 ]]; then
  signing_note="**Signing:** the macOS \`.dmg\` and \`.zip\` are signed with the Developer ID of Pavel Stegnii and notarized by Apple, so they open without a Gatekeeper warning. The Windows and Linux files are not signed yet: Windows SmartScreen warns on first run (More info → Run anyway)."
else
  signing_note="**UNSIGNED:** none of these files is code-signed, notarized or GPG-signed. Windows SmartScreen and macOS Gatekeeper warn on first run (Windows: More info → Run anyway; macOS: System Settings → Privacy & Security → Open Anyway)."
fi
notes=$(mktemp)
cat > "$notes" <<EOF
**Test build of \`main\` at ${short} (${date}), built and published automatically by the \`release-build\` workflow after every package passed its checks. Not a release.** Do not use it against production hosts.

${signing_note} Check every download against \`SHA256SUMS\` (\`sha256sum -c SHA256SUMS\` on Linux, \`shasum -a 256 -c SHA256SUMS\` on macOS). The in-app updater never offers preview builds like this one (they carry no signed update data).

| System | Files |
|---|---|
| Windows 10/11 x64 | \`.msi\` installer, portable \`.zip\` |
| macOS (Apple silicon) | \`.dmg\`, \`.zip\` (\`macos-arm64\`) |
| macOS (Intel) | \`.dmg\`, \`.zip\` (\`macos-x86_64\`) |
| Linux x64 | \`.deb\`, \`.rpm\`, \`.AppImage\`, portable \`.tar.gz\` |
| Linux ARM64 (aarch64; Raspberry Pi 4/5) | \`.deb\` (\`arm64\`), \`.rpm\`, \`.AppImage\`, portable \`.tar.gz\` (\`aarch64\`) |

${since}:

${log}

Install and first-run steps: https://myxterm.org/download
EOF

echo "tag:   $tag"
echo "title: $title"
echo "previous preview: ${prev:-none}"
echo "--- notes"; cat "$notes"; echo "---"

# ---------- 3. publish ----------
existing=$(gh api "repos/${repo}/releases?per_page=100" --jq ".[] | select(.tag_name == \"${tag}\") | [(.id | tostring), (.draft | tostring)] | @tsv" || true)
if grep -q $'\tfalse$' <<< "$existing"; then
  echo "::notice::${tag} is already published (a re-run of the same commit): nothing to publish"
else
  # A draft of this tag is the leftover of a cancelled run: replace it.
  while IFS=$'\t' read -r id _; do [[ -n "$id" ]] && run gh api -X DELETE "repos/${repo}/releases/${id}"; done <<< "$existing"
  # With files, gh creates a draft, uploads everything, then publishes: never a half-filled public release.
  run gh release create "$tag" "$dist"/* --repo "$repo" --target "$sha" --prerelease \
    --title "$title" --notes-file "$notes"
fi

# ---------- 4. keep the newest $keep previews ----------
list=$(previews)
if [[ "$dry" == 1 ]] && ! grep -q $'\t'"${tag}"$'\t' <<< "$list"; then
  list=$(printf '9999-12-31T00:00:00Z\t%s\t0\n%s' "$tag" "$list")   # count the one a real run would have published
fi
n=0
while IFS=$'\t' read -r _ t _; do
  [[ -z "$t" ]] && continue
  n=$((n + 1))
  if (( n > keep )); then
    [[ "$t" =~ $pattern ]] || { echo "::error::refusing to delete $t"; exit 1; }
    echo "deleting old preview $t (release and tag)"
    run gh release delete "$t" --repo "$repo" --cleanup-tag --yes
  else
    echo "keeping $t"
  fi
done <<< "$list"
# Drafts of preview-* tags (left by cancelled runs) other than this one: a draft has no git tag yet.
gh api --paginate "repos/${repo}/releases?per_page=100" \
  --jq ".[] | select(.draft and (.tag_name | test(\"${pattern}\")) and .tag_name != \"${tag}\") | [(.id | tostring), .tag_name] | @tsv" \
  | while IFS=$'\t' read -r id t; do
      [[ -n "$id" ]] || continue
      echo "deleting stale draft $t"; run gh api -X DELETE "repos/${repo}/releases/${id}"
    done

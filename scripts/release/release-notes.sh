#!/bin/sh
# The "What's new" part of a GitHub release body for a v* tag, in Markdown, from CHANGELOG.md:
#   scripts/release/release-notes.sh v0.1.0-rc.6 [CHANGELOG.md]
# Prints the `## [<version>]` section of that version (`## [0.1.0-rc.6] - 2026-12-08`), or, when the changelog has no
# section for it yet, its `## [Unreleased]` section, then links to the release notes page and how to get help.
# Used by job draft-release in .github/workflows/release-build.yml; the signing and checksum text follows it there.
# POSIX sh + awk only. Bounded: GitHub allows 125,000 characters in a release body; this part stays under 100,000.
set -eu

tag=${1:?usage: release-notes.sh <tag> [CHANGELOG.md]}
changelog=${2:-CHANGELOG.md}
version=${tag#v}
max=100000

section() {
	# $1: heading text to match after "## [" (exact, up to "]"); prints the body without the heading line.
	awk -v want="$1" '
		/^## / {
			if (found) exit
			h = $0
			sub(/^## \[?/, "", h)
			sub(/\].*$/, "", h)
			sub(/ .*$/, "", h)
			if (tolower(h) == tolower(want)) { found = 1; next }
		}
		/^\[[^]]+\]: / { if (found) exit }
		found { print }
	' "$changelog"
}

has_entries() {
	printf '%s\n' "$1" | grep -q '^- '
}

body=""
heading="What's new in ${tag}"
if [ -f "$changelog" ]; then
	body=$(section "$version")
	if ! has_entries "$body"; then
		body=$(section "Unreleased")
		heading="What's new in ${tag} (from the Unreleased section of CHANGELOG.md)"
	fi
fi

if has_entries "$body"; then
	# Trim leading and trailing blank lines; cut at a line boundary if it is too long for a release body.
	body=$(printf '%s\n' "$body" | awk 'NF { started = 1 } started { lines[++n] = $0 } END {
		while (n > 0 && lines[n] ~ /^[[:space:]]*$/) n--
		for (i = 1; i <= n; i++) print lines[i] }')
	if [ "$(printf '%s' "$body" | wc -c | tr -d ' ')" -gt "$max" ]; then
		body=$(printf '%s\n' "$body" | awk -v max="$max" '{ size += length($0) + 1; if (size > max) exit; print }')
		body="${body}

(Shortened here: the full list is in CHANGELOG.md.)"
	fi
	printf '## %s\n\n%s\n\n' "$heading" "$body"
else
	printf '## What'"'"'s new in %s\n\nCHANGELOG.md has no entries for this version.\n\n' "$tag"
fi

printf '%s\n\n' "Release notes for every version: https://myxterm.org/docs/changelog · Full changelog: https://github.com/adramelech/MyXterm/blob/${tag}/CHANGELOG.md"
printf '%s\n' "Questions or problems? Start a discussion at https://github.com/adramelech/MyXterm/discussions or open an issue — we usually respond within hours to a few days."

#!/usr/bin/env bash
# Developer ID signing and notarization of MyXterm.app and its .dmg (docs/release/SIGNING.md). Run by the macOS job of
# .github/workflows/release-build.yml, and only when the owner's secrets exist; `rehearse` needs no secret.
#
#   macos-sign.sh rehearse <MyXterm.app>   ad-hoc sign a COPY with the hardened runtime + entitlements and start it
#                                          (proves the options and the entitlements file; the app itself is untouched)
#   macos-sign.sh import-cert              MACOS_CERT_P12_BASE64 + MACOS_CERT_PASSWORD -> a temporary keychain
#   macos-sign.sh app <MyXterm.app>        sign (helper, then bundle), notarize, staple, assert Gatekeeper accepts it
#   macos-sign.sh dmg <file.dmg>           sign, notarize, staple, assert
#   macos-sign.sh cleanup                  delete the temporary keychain and key files
#
# Environment: APPLE_TEAM_ID, and for notarization either ASC_KEY_ID + ASC_ISSUER_ID + ASC_KEY_P8_BASE64 (App Store
# Connect API key, preferred) or APPLE_ID + APPLE_APP_PASSWORD (app-specific password). With a certificate but no
# notarization credentials the app is signed only and the script says so (Gatekeeper still warns).
# No secret is ever printed; the certificate lives in a keychain with a random password that only this job knows.
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
entitlements="$here/../../packaging/macos/entitlements.plist"
tmp=${RUNNER_TEMP:-${TMPDIR:-/tmp}}
keychain="$tmp/myxterm-signing.keychain-db"
p8="$tmp/myxterm-asc-key.p8"
helpers_rel=("Contents/MacOS/myxterm-rdp-engine" "Contents/MacOS/myxterm-vnc-engine")
xserver_rel="Contents/MacOS/myxterm-xserver"

note() { echo "::notice::$*"; }
fail() { echo "::error::$*"; exit 1; }

# Nested code first, then the bundle (no --deep). Ad-hoc ("-") signatures get no timestamp.
sign_app() { # <identity> <app>
  local id=$1 app=$2 ts=(--timestamp) kc=()
  if [[ "$id" == "-" ]]; then ts=(--timestamp=none); else kc=(--keychain "$keychain"); fi
  plutil -lint "$entitlements" > /dev/null
  # Any dylib a later build bundles (none today), deepest first, then the helper engines (RDP and VNC), then the bundle.
  local lib
  while IFS= read -r lib; do
    codesign --force --options runtime "${ts[@]}" ${kc[@]+"${kc[@]}"} --sign "$id" "$lib"
  done < <(find "$app/Contents" -type f -name '*.dylib' | awk -F/ '{ print NF "\t" $0 }' | sort -rn -k1,1 | cut -f2-)
  local helper_rel
  for helper_rel in "${helpers_rel[@]}"; do
    codesign --force --options runtime "${ts[@]}" ${kc[@]+"${kc[@]}"} --sign "$id" "$app/$helper_rel"
  done
  # The X server (SSH-018) keeps its own name and gets no entitlements: it refuses to run with any.
  if [[ -e "$app/$xserver_rel" ]]; then
    codesign --force --options runtime "${ts[@]}" ${kc[@]+"${kc[@]}"} --identifier org.myxterm.xserver --sign "$id" "$app/$xserver_rel"
  fi
  codesign --force --options runtime "${ts[@]}" ${kc[@]+"${kc[@]}"} --entitlements "$entitlements" --sign "$id" "$app"
  codesign --verify --deep --strict --verbose=2 "$app"
  local info
  info=$(codesign -dvvv "$app" 2>&1)
  grep -E '^(Identifier|Authority|TeamIdentifier|flags|CodeDirectory|Timestamp|Signature)' <<< "$info" || true
  grep -Eq 'flags=0x[0-9a-f]+\(.*runtime.*\)' <<< "$info" || fail "the hardened runtime flag is missing on $app"
  # Captured first: `codesign … | grep -q` can fail under pipefail when grep exits before codesign has written all.
  for helper_rel in "${helpers_rel[@]}"; do
    info=$(codesign -dvvv "$app/$helper_rel" 2>&1)
    grep -Eq 'flags=0x[0-9a-f]+\(.*runtime.*\)' <<< "$info" || fail "the hardened runtime flag is missing on $helper_rel"
  done
  "$here/x-server-pair-macos.sh" "$app" "$(lipo -archs "$app/Contents/MacOS/MyXterm")"
  info=$(codesign -d --entitlements - --xml "$app" 2> /dev/null)
  grep -q 'com.apple.security.automation.apple-events' <<< "$info" || fail "the entitlements are missing on $app"
}

identity() { # the SHA-1 of the one valid Developer ID Application identity (of APPLE_TEAM_ID, when set) in the keychain
  local ids team=""
  [[ -n "${APPLE_TEAM_ID:-}" ]] && team="($APPLE_TEAM_ID)\""
  ids=$(security find-identity -v -p codesigning "$keychain" \
    | awk -v team="$team" 'index($0, "\"Developer ID Application: ") && index($0, team) { print $2 }' | sort -u)
  if [[ $(grep -c . <<< "$ids") -gt 1 ]]; then
    echo "::error::more than one Developer ID Application identity in the keychain" >&2; return 1
  fi
  echo "$ids"
}

have_notary_credentials() {
  [[ -n "${ASC_KEY_ID:-}" && -n "${ASC_ISSUER_ID:-}" && -n "${ASC_KEY_P8_BASE64:-}" ]] \
    || [[ -n "${APPLE_ID:-}" && -n "${APPLE_APP_PASSWORD:-}" && -n "${APPLE_TEAM_ID:-}" ]]
}

notarize() { # <zip or dmg>
  local file=$1 auth=() out id status
  if [[ -n "${ASC_KEY_ID:-}" && -n "${ASC_ISSUER_ID:-}" && -n "${ASC_KEY_P8_BASE64:-}" ]]; then
    (umask 077 && printf '%s' "$ASC_KEY_P8_BASE64" | base64 --decode > "$p8")
    auth=(--key "$p8" --key-id "$ASC_KEY_ID" --issuer "$ASC_ISSUER_ID")
  else
    auth=(--apple-id "$APPLE_ID" --team-id "$APPLE_TEAM_ID" --password "$APPLE_APP_PASSWORD")
  fi
  out=$(xcrun notarytool submit "$file" "${auth[@]}" --wait --timeout 45m --output-format json)
  id=$(plutil -extract id raw -o - - <<< "$out")
  status=$(plutil -extract status raw -o - - <<< "$out")
  echo "notarization $id: $status"
  if [[ "$status" != Accepted ]]; then
    xcrun notarytool log "$id" "${auth[@]}" || true
    fail "Apple did not accept $(basename "$file") for notarization ($status)"
  fi
}

cmd=${1:?usage: macos-sign.sh rehearse|import-cert|app|dmg|cleanup [path]}
case "$cmd" in
  rehearse)
    app=${2:?}
    copy="$tmp/hardened-rehearsal/MyXterm.app"
    rm -rf "$tmp/hardened-rehearsal" && mkdir -p "$tmp/hardened-rehearsal"
    ditto "$app" "$copy"
    sign_app - "$copy"
    # Both programs start under the hardened runtime with these entitlements (no window: --version, --self-check).
    "$copy/Contents/MacOS/MyXterm" --version
    # The X server too, as this signature leaves it: started in its cage by the app beside it.
    if [[ -e "$copy/$xserver_rel" ]]; then "$copy/Contents/MacOS/MyXterm" --self-check --x-server; else "$copy/Contents/MacOS/MyXterm" --self-check; fi
    rm -rf "$tmp/hardened-rehearsal"
    echo "hardened-runtime rehearsal passed (ad-hoc signature on a copy; the packaged app is unchanged)"
    ;;
  import-cert)
    : "${MACOS_CERT_P12_BASE64:?}" "${MACOS_CERT_PASSWORD:?}"
    pw=$(openssl rand -hex 24)
    p12="$tmp/myxterm-cert.p12"
    (umask 077 && printf '%s' "$MACOS_CERT_P12_BASE64" | base64 --decode > "$p12")
    security delete-keychain "$keychain" 2> /dev/null || true
    security create-keychain -p "$pw" "$keychain"
    security set-keychain-settings -lut 3600 "$keychain"
    security unlock-keychain -p "$pw" "$keychain"
    security import "$p12" -k "$keychain" -P "$MACOS_CERT_PASSWORD" -T /usr/bin/codesign -T /usr/bin/security > /dev/null
    rm -f "$p12"
    security set-key-partition-list -S apple-tool:,apple:,codesign: -s -k "$pw" "$keychain" > /dev/null
    # codesign looks identities up through the search list: add ours, keep the existing ones.
    # shellcheck disable=SC2046
    security list-keychains -d user -s "$keychain" $(security list-keychains -d user | tr -d '"')
    id=$(identity)
    [[ -n "$id" ]] || fail "the .p12 holds no 'Developer ID Application' identity"
    subject=$(security find-identity -v -p codesigning "$keychain" | grep 'Developer ID Application' | head -n1)
    if [[ -n "${APPLE_TEAM_ID:-}" && "$subject" != *"($APPLE_TEAM_ID)"* ]]; then
      fail "the certificate's team is not APPLE_TEAM_ID"
    fi
    echo "imported: ${subject#*\"}" | tr -d '"'
    ;;
  app)
    app=${2:?}
    id=$(identity); [[ -n "$id" ]] || fail "no signing identity: run import-cert first"
    sign_app "$id" "$app"
    if have_notary_credentials; then
      zip="$tmp/MyXterm-notarize.zip"
      ditto -c -k --keepParent "$app" "$zip"
      notarize "$zip"
      rm -f "$zip"
      xcrun stapler staple "$app"
      xcrun stapler validate "$app"
      verdict=$(spctl -a -vv -t exec "$app" 2>&1) || { echo "$verdict"; fail "Gatekeeper rejects the notarized app"; }
      echo "$verdict"
      grep -q 'source=Notarized Developer ID' <<< "$verdict" || fail "Gatekeeper does not see a notarized Developer ID app"
      [[ -n "${GITHUB_ENV:-}" ]] && echo "MAC_SIGNING=notarized" >> "$GITHUB_ENV"
      note "MyXterm.app: signed with the Developer ID, notarized and stapled"
    else
      [[ -n "${GITHUB_ENV:-}" ]] && echo "MAC_SIGNING=signed" >> "$GITHUB_ENV"
      echo "::warning::MyXterm.app is signed with the Developer ID but NOT notarized (no ASC_* or APPLE_ID/APPLE_APP_PASSWORD secrets): Gatekeeper still warns"
    fi
    ;;
  dmg)
    dmg=${2:?}
    id=$(identity); [[ -n "$id" ]] || fail "no signing identity: run import-cert first"
    codesign --force --timestamp --keychain "$keychain" --sign "$id" "$dmg"
    codesign --verify --verbose=2 "$dmg"
    if have_notary_credentials; then
      notarize "$dmg"
      xcrun stapler staple "$dmg"
      xcrun stapler validate "$dmg"
      verdict=$(spctl -a -vv -t open --context context:primary-signature "$dmg" 2>&1) || { echo "$verdict"; fail "Gatekeeper rejects the notarized dmg"; }
      echo "$verdict"
      grep -q 'source=Notarized Developer ID' <<< "$verdict" || fail "Gatekeeper does not see a notarized Developer ID dmg"
      note "$(basename "$dmg"): signed, notarized and stapled"
    else
      echo "::warning::$(basename "$dmg") is signed but NOT notarized"
    fi
    ;;
  cleanup)
    security delete-keychain "$keychain" 2> /dev/null || true
    rm -f "$p8" "$tmp/myxterm-cert.p12" "$tmp/MyXterm-notarize.zip"
    ;;
  *) fail "unknown command $cmd" ;;
esac

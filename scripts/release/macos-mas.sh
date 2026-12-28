#!/usr/bin/env bash
# The Mac App Store edition (MAS-001, docs/release/MAC_APP_STORE.md): signs target/mas/<profile>/MyXterm.app for the app
# sandbox, checks it and makes the .pkg for App Store Connect. Run by .github/workflows/mac-app-store.yml.
#
#   macos-mas.sh toolchain <app>       writes which Xcode and SDK built it into Info.plist (App Store Connect reads it)
#   macos-mas.sh adhoc <app>           signs for tests on this Mac: no certificate, no profile; can't be uploaded
#   macos-mas.sh check <app>           Info.plist, entitlements, architecture, programs inside, private macOS functions,
#                                      nothing of the other edition (its updater, the programs it starts)
#   macos-mas.sh digest <app>          SHA-256 of the three programs: what was tested is what gets signed
#   macos-mas.sh self-check <app>      starts it in the sandbox without a window
#   macos-mas.sh import-cert           the two certificates -> a temporary keychain
#   macos-mas.sh sign <app>            signs with "Apple Distribution" and the provisioning profile
#   macos-mas.sh pkg <app> <out.pkg>   the installer package (signed after import-cert, else unsigned: a rehearsal)
#   macos-mas.sh validate <pkg>        Apple's own check of the package, nothing is handed in
#   macos-mas.sh upload <pkg>          sends it to App Store Connect (TestFlight); this submits nothing to App Review
#   macos-mas.sh cleanup               deletes the temporary keychain and key files
#
# Environment (secrets of the GitHub environment `macos-signing`): APPLE_TEAM_ID; MAS_CERTS_P12_BASE64 and
# MAS_CERTS_PASSWORD (one .p12 with both certificates); MAS_PROFILE_BASE64 (the provisioning profile); for validate and
# upload ASC_KEY_ID, ASC_ISSUER_ID, ASC_KEY_P8_BASE64. No secret is ever printed.
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
mas="$here/../../packaging/macos/mas"
tmp=${RUNNER_TEMP:-${TMPDIR:-/tmp}}
keychain="$tmp/myxterm-mas.keychain-db"
keys="$tmp/myxterm-mas-keys"
helpers=(myxterm-rdp-engine myxterm-vnc-engine)

note() { echo "::notice::$*"; }
fail() { echo "::error::$*"; exit 1; }
plist() { /usr/libexec/PlistBuddy -c "$2" "$1"; }
key() { plutil -extract "$2" raw -o - "$1" 2> /dev/null || true; }

# The helpers first, then the app: what is inside must be sealed before what is around it.
seal() { # <identity> <app> <entitlements of the app>
  local id=$1 app=$2 ent=$3 opts=(--force --options runtime) h
  if [[ "$id" == "-" ]]; then opts+=(--timestamp=none); else opts+=(--timestamp --keychain "$keychain"); fi
  if find "$app/Contents" -type f \( -name '*.dylib' -o -name '*.so' \) | grep -q .; then
    fail "the app holds a library: this script signs programs only"
  fi
  for h in "${helpers[@]}"; do
    codesign "${opts[@]}" --identifier "$(key "$app/Contents/Info.plist" CFBundleIdentifier).$h" \
      --entitlements "$mas/helper-entitlements.plist" --sign "$id" "$app/Contents/MacOS/$h"
  done
  codesign "${opts[@]}" --entitlements "$ent" --sign "$id" "$app"
  codesign --verify --deep --strict --verbose=2 "$app"
}

rights() { # the entitlements a program was signed with, one "key=value" per line, sorted
  codesign -d --entitlements - --xml "$1" 2> /dev/null | plutil -convert json -o - - \
    | tr -d '{}' | tr ',' '\n' | tr -d '" ' | sed 's/:/=/' | sort
}

import_cert() {
  : "${MAS_CERTS_P12_BASE64:?}" "${MAS_CERTS_PASSWORD:?}" "${APPLE_TEAM_ID:?}"
  local pw p12="$tmp/myxterm-mas.p12"
  pw=$(openssl rand -hex 24)
  (umask 077 && printf '%s' "$MAS_CERTS_P12_BASE64" | base64 --decode > "$p12")
  security delete-keychain "$keychain" 2> /dev/null || true
  security create-keychain -p "$pw" "$keychain"
  security set-keychain-settings -lut 3600 "$keychain"
  security unlock-keychain -p "$pw" "$keychain"
  security import "$p12" -k "$keychain" -P "$MAS_CERTS_PASSWORD" -T /usr/bin/codesign -T /usr/bin/productbuild -T /usr/bin/security > /dev/null
  rm -f "$p12"
  security set-key-partition-list -S apple-tool:,apple:,codesign:,productbuild: -s -k "$pw" "$keychain" > /dev/null
  # shellcheck disable=SC2046
  security list-keychains -d user -s "$keychain" $(security list-keychains -d user | tr -d '"')
  [[ -n "$(identity app)" ]] || fail "the .p12 holds no valid 'Apple Distribution' certificate of team APPLE_TEAM_ID (expired, or Apple's intermediate WWDR G3 is missing in the file: docs/release/SIGNING.md 3.7)"
  [[ -n "$(identity installer)" ]] || fail "the .p12 holds no valid 'Mac Installer Distribution' certificate of team APPLE_TEAM_ID (the same reasons)"
  echo "both certificates imported"
}

# Apple calls each of them by an older name, too.
identity() { # app|installer: the SHA-1 of the first valid one of APPLE_TEAM_ID
  local names='"Apple Distribution: |"3rd Party Mac Developer Application: ' policy=(-p codesigning)
  if [[ $1 == installer ]]; then names='"3rd Party Mac Developer Installer: |"Mac Installer Distribution: '; policy=(); fi
  security find-identity -v ${policy[@]+"${policy[@]}"} "$keychain" | grep -E "$names" | grep -F "($APPLE_TEAM_ID)" | awk 'NR == 1 { print $2 }'
}

asc_auth() { # altool reads the key from a folder
  : "${ASC_KEY_ID:?}" "${ASC_ISSUER_ID:?}" "${ASC_KEY_P8_BASE64:?}"
  mkdir -p "$keys" && chmod 700 "$keys"
  (umask 077 && printf '%s' "$ASC_KEY_P8_BASE64" | base64 --decode > "$keys/AuthKey_$ASC_KEY_ID.p8")
  export API_PRIVATE_KEYS_DIR="$keys"
}

cmd=${1:-}
case "$cmd" in
  toolchain)
    info="${2:?}/Contents/Info.plist"
    sdk() { xcrun --sdk macosx "$@"; }
    xcode=$(xcodebuild -version | awk 'NR == 1 { print $2 }')
    IFS=. read -r major minor patch <<< "$xcode.0.0"
    set_key() { plutil -replace "$1" -string "$2" "$info"; }
    set_key BuildMachineOSBuild "$(sw_vers -buildVersion)"
    set_key DTCompiler com.apple.compilers.llvm.clang.1_0
    set_key DTPlatformName macosx
    set_key DTPlatformVersion "$(sdk --show-sdk-version)"
    set_key DTPlatformBuild "$(sdk --show-sdk-build-version)"
    set_key DTSDKName "macosx$(sdk --show-sdk-version)"
    set_key DTSDKBuild "$(sdk --show-sdk-build-version)"
    set_key DTXcode "$(printf '%02d%d%d' "$major" "$minor" "${patch%%.*}")"
    set_key DTXcodeBuild "$(xcodebuild -version | awk '/Build version/ { print $3 }')"
    plutil -lint "$info"
    ;;
  adhoc)
    seal - "${2:?}" "$mas/entitlements.plist"
    echo "signed for this Mac only (no certificate)"
    ;;
  check)
    app=${2:?} info="$2/Contents/Info.plist"
    for k in CFBundleIdentifier CFBundleShortVersionString CFBundleVersion LSMinimumSystemVersion LSApplicationCategoryType \
      NSLocalNetworkUsageDescription NSDownloadsFolderUsageDescription NSHumanReadableCopyright; do
      [[ -n "$(key "$info" "$k")" ]] || fail "Info.plist: no $k"
    done
    [[ "$(key "$info" CFBundleVersion)" =~ ^[0-9]+(\.[0-9]+){0,2}$ ]] || fail "Info.plist: the build number must be digits and dots"
    [[ "$(key "$info" CFBundleShortVersionString)" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || fail "Info.plist: the version must be three numbers"
    [[ -z "$(key "$info" NSAppleEventsUsageDescription)" ]] || fail "Info.plist: this edition sends no Apple Events"
    plutil -lint "$info" "$app/Contents/Resources/PrivacyInfo.xcprivacy"
    # Only the three programs, nothing else that can run.
    found=$(cd "$app/Contents" && find . -type f -perm +111 | sort | tr '\n' ' ')
    [[ "$found" == "./MacOS/MyXterm ./MacOS/myxterm-rdp-engine ./MacOS/myxterm-vnc-engine " ]] || fail "programs in the app: $found"
    archs=$(lipo -archs "$app/Contents/MacOS/MyXterm")
    for h in "${helpers[@]}"; do
      [[ "$(lipo -archs "$app/Contents/MacOS/$h")" == "$archs" ]] || fail "$h is not for: $archs"
      want=$(plutil -convert json -o - "$mas/helper-entitlements.plist" | tr -d '{}" ' | tr ',' '\n' | sed 's/:/=/' | sort)
      [[ "$(rights "$app/Contents/MacOS/$h")" == "$want" ]] || fail "$h has other entitlements than helper-entitlements.plist"
    done
    want=$(plutil -convert json -o - "$mas/entitlements.plist" | tr -d '{}" ' | tr ',' '\n' | sed 's/:/=/' | sort)
    have=$(rights "$app/Contents/MacOS/MyXterm")
    extra=$(comm -13 <(echo "$want") <(echo "$have") | grep -vE '^com\.apple\.(application-identifier|developer\.team-identifier)=' || true)
    [[ -z "$extra" && -z "$(comm -23 <(echo "$want") <(echo "$have"))" ]] || { diff <(echo "$want") <(echo "$have") || true; fail "the app has other entitlements than entitlements.plist"; }
    codesign --verify --deep --strict "$app"
    # Nothing left of the website edition: the way around the sandbox (review M1), its updater with its server and keys,
    # and the programs it starts (code review R1, H1, H2; R2, MUST-2). Texts, so no proof; the rule itself is in
    # crates/spawn-lock.
    texts=$(strings -a "$app/Contents/MacOS/MyXterm")
    release_key=$(tail -1 "$here/../../crates/update/keys/release.pub")
    for no in 'NSUserUnixTask' 'NSUserScriptTask' 'org.myxterm.MyXterm/update' "$release_key" \
      'releases/latest/download/latest.json' 'api.github.com/repos' \
      /usr/bin/open /usr/bin/osascript /usr/bin/ssh /bin/bash /bin/ps /usr/sbin/scutil sw_vers /usr/bin/ditto /usr/bin/xattr; do
      if grep -qF -- "$no" <<< "$texts"; then fail "the program still holds \"$no\""; fi
    done
    # No local terminal: nothing opens a pseudo-terminal.
    names=$(nm -u "$app/Contents/MacOS/MyXterm")
    for no in _openpty _forkpty _login_tty _posix_openpt; do
      if grep -qx -- "[[:space:]]*$no" <<< "$names"; then fail "the program still uses $no"; fi
    done
    "$here/macos-private-api.sh" "$app"
    echo "checked: $(key "$info" CFBundleIdentifier) $(key "$info" CFBundleShortVersionString) ($(key "$info" CFBundleVersion)), $archs"
    ;;
  digest)
    (cd "${2:?}/Contents/MacOS" && shasum -a 256 *)
    ;;
  self-check)
    app=${2:?}
    # Started by its own path: macOS puts it into the sandbox because of its signature, as Finder would.
    "$app/Contents/MacOS/MyXterm" --version
    "$app/Contents/MacOS/MyXterm" --self-check
    ;;
  import-cert) import_cert ;;
  sign)
    app=${2:?} info="$2/Contents/Info.plist"
    # A build for tests on one's own Mac (MYXTERM_MAS_ADHOC_KEYCHAIN) keeps passwords in the login keychain (H3).
    texts=$(strings -a "$app/Contents/MacOS/MyXterm")
    if grep -qF 'a test build, not for the App Store' <<< "$texts"; then
      fail "this is a build for tests: it uses the login keychain"
    fi
    : "${APPLE_TEAM_ID:?}" "${MAS_PROFILE_BASE64:?}"
    id=$(identity app); [[ -n "$id" ]] || fail "no certificate: run import-cert first"
    bundle=$(key "$info" CFBundleIdentifier)
    profile="$app/Contents/embedded.provisionprofile"
    printf '%s' "$MAS_PROFILE_BASE64" | base64 --decode > "$profile"
    xattr -c "$profile"
    security cms -D -i "$profile" > "$tmp/mas-profile.plist"
    for_app=$(plist "$tmp/mas-profile.plist" 'Print :Entitlements:com.apple.application-identifier')
    [[ "$for_app" == "$APPLE_TEAM_ID.$bundle" ]] || fail "the provisioning profile is for $for_app, the app is $APPLE_TEAM_ID.$bundle"
    rm -f "$tmp/mas-profile.plist"
    ent="$tmp/mas-entitlements.plist"
    cp "$mas/entitlements.plist" "$ent"
    plist "$ent" "Add :com.apple.application-identifier string $APPLE_TEAM_ID.$bundle"
    plist "$ent" "Add :com.apple.developer.team-identifier string $APPLE_TEAM_ID"
    seal "$id" "$app" "$ent"
    rm -f "$ent"
    note "signed for the Mac App Store. This copy starts only after App Store Connect has signed it again (TestFlight)"
    ;;
  pkg)
    app=${2:?} out=${3:?}
    id=""
    if [[ -f "$keychain" ]]; then id=$(identity installer); fi
    if [[ -n "$id" ]]; then
      productbuild --component "$app" /Applications --sign "$id" --keychain "$keychain" "$out"
      pkgutil --check-signature "$out"
    else
      productbuild --component "$app" /Applications "$out"
      note "$(basename "$out") is not signed: a rehearsal, App Store Connect won't take it"
    fi
    ;;
  validate)
    asc_auth
    xcrun altool --validate-app -f "${2:?}" -t macos --apiKey "$ASC_KEY_ID" --apiIssuer "$ASC_ISSUER_ID"
    ;;
  upload)
    asc_auth
    xcrun altool --upload-app -f "${2:?}" -t macos --apiKey "$ASC_KEY_ID" --apiIssuer "$ASC_ISSUER_ID"
    note "sent to App Store Connect. It appears under TestFlight after Apple has processed it; nothing was submitted to App Review"
    ;;
  cleanup)
    security delete-keychain "$keychain" 2> /dev/null || true
    rm -rf "$keys" "$tmp/myxterm-mas.p12" "$tmp/mas-entitlements.plist" "$tmp/mas-profile.plist"
    ;;
  *) sed -n '2,22p' "$0" >&2; exit 2 ;;
esac

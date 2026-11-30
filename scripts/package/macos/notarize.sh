#!/bin/bash
# Submits Snapx.app to Apple's notary service, waits for the result, then
# staples and validates the ticket.
#
#   SNAPX_NOTARY_PROFILE=snapx-notary scripts/package/macos/notarize.sh
#
# Credentials come from a notarytool keychain profile, never from arguments:
#   xcrun notarytool store-credentials snapx-notary \
#     --apple-id "$APPLE_ID" --team-id "$TEAM_ID" --password "$APP_PASSWORD"
#
# The app must already be Developer ID signed with the hardened runtime; this
# script does not sign or verify the signature beyond notarytool's checks.
set -euo pipefail

die() { echo "notarize.sh: $*" >&2; exit 1; }
usage() {
  cat <<'EOF'
usage: notarize.sh [--app PATH] [--profile NAME] [--output DIR] [--keep]

  --app PATH       Snapx.app (default target/package/macos/Snapx.app)
  --profile NAME   notarytool keychain profile; defaults to SNAPX_NOTARY_PROFILE
  --output DIR     where the temporary submission zip is written
  --keep           keep the submission zip after success
EOF
}

root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../../.." && pwd)
app=$root/target/package/macos/Snapx.app
profile=${SNAPX_NOTARY_PROFILE:-}
output=$root/target/package/macos
keep=0
while (( $# )); do
  case $1 in
    --app) [[ $# -ge 2 ]] || die "--app needs a value"; app=$2; shift 2 ;;
    --profile) [[ $# -ge 2 ]] || die "--profile needs a value"; profile=$2; shift 2 ;;
    --output) [[ $# -ge 2 ]] || die "--output needs a value"; output=$2; shift 2 ;;
    --keep) keep=1; shift ;;
    -h|--help) usage; exit 0 ;;
    *) usage >&2; die "unknown argument: $1" ;;
  esac
done

[[ -d $app ]] || die "no app bundle at $app"
[[ -n $profile ]] || die "set SNAPX_NOTARY_PROFILE or pass --profile (a notarytool keychain profile)"
command -v xcrun > /dev/null 2>&1 || die "xcrun is required"
xcrun -f notarytool > /dev/null 2>&1 || die "notarytool is not installed (Xcode command line tools are required)"
command -v ditto > /dev/null 2>&1 || die "ditto is required"
xcrun -f stapler > /dev/null 2>&1 || die "stapler is required (Xcode command line tools)"

mkdir -p "$output"
zip=$output/Snapx-notarize.zip
rm -f "$zip"
if (( ! keep )); then
  trap 'rm -f "$zip"' EXIT
fi

echo "notarize.sh: submitting $app with profile $profile"
ditto -c -k --keepParent "$app" "$zip"
result=$(xcrun notarytool submit "$zip" --keychain-profile "$profile" --wait --output-format json) \
  || die "notarytool submit failed"
status=$(printf '%s\n' "$result" | sed -n 's/.*"status"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' | head -n 1)
submission=$(printf '%s\n' "$result" | sed -n 's/.*"id"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' | head -n 1)
[[ -n $status ]] || die "notarytool returned no status: $result"
if [[ $status != Accepted ]]; then
  if [[ -n $submission ]]; then
    echo "notarize.sh: notary log for $submission" >&2
    xcrun notarytool log "$submission" --keychain-profile "$profile" >&2 || true
  fi
  die "notarization status is $status"
fi

echo "notarize.sh: accepted; stapling $app"
xcrun stapler staple "$app"
xcrun stapler validate "$app"
echo "Notarized and stapled $app"

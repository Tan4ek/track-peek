#!/bin/bash
set -euo pipefail
TRACK_PROFILE="${1:?Usage: bash tools/notarize.sh KEYCHAIN_PROFILE}"
cd "$(dirname "$0")/.."
TRACK_ROOT="$PWD"
source tools/package-lock.sh
TRACK_APP="$TRACK_ROOT/dist/TrackPeek.app"
TRACK_VERSION="$(/usr/libexec/PlistBuddy -c 'Print :CFBundleShortVersionString' "$TRACK_APP/Contents/Info.plist")"
if [[ ! "$TRACK_VERSION" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]
then
    echo "Invalid bundle version." >&2
    exit 1
fi
bash tools/check-bundle.sh "$TRACK_APP"
TRACK_STAGE="$(mktemp -d "$TRACK_ROOT/dist/.notarize.XXXXXX")"
codesign -dv --verbose=2 "$TRACK_APP" 2> "$TRACK_STAGE/signature.txt"
if ! grep -q '^Authority=Developer ID Application:' "$TRACK_STAGE/signature.txt"
then
    echo "Developer ID Application signing is required; refusing an ad-hoc build." >&2
    exit 1
fi
TRACK_ZIP="TrackPeek-$TRACK_VERSION-macos-arm64.zip"
ditto -c -k --sequesterRsrc --keepParent "$TRACK_APP" "$TRACK_STAGE/submission.zip"
xcrun notarytool submit "$TRACK_STAGE/submission.zip" --keychain-profile "$TRACK_PROFILE" --wait --output-format json > "$TRACK_ROOT/dist/notarization.json"
test "$(plutil -extract status raw -o - "$TRACK_ROOT/dist/notarization.json")" = Accepted
xcrun stapler staple "$TRACK_APP"
xcrun stapler validate "$TRACK_APP"
spctl --assess --type execute "$TRACK_APP"
ditto -c -k --sequesterRsrc --keepParent "$TRACK_APP" "$TRACK_STAGE/$TRACK_ZIP"
mv "$TRACK_STAGE/$TRACK_ZIP" "$TRACK_ROOT/dist/$TRACK_ZIP"
cd "$TRACK_ROOT/dist"
shasum -a 256 "$TRACK_ZIP" > "$TRACK_ZIP.sha256"
echo "Notarized and stapled: dist/$TRACK_ZIP"

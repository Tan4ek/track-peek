#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/.."
TRACK_ROOT="$PWD"
source tools/package-lock.sh
export MACOSX_DEPLOYMENT_TARGET=15.0
TRACK_ARCH="$(uname -m)"
if [[ "$TRACK_ARCH" != arm64 ]]
then
    echo "This release targets Apple Silicon (arm64)." >&2
    exit 1
fi
TRACK_VERSION="$(sed -n 's/^version = "\([^"]*\)"$/\1/p' Cargo.toml)"
if [[ ! "$TRACK_VERSION" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]
then
    echo "Cargo.toml must declare a numeric release version." >&2
    exit 1
fi
TRACK_BUILD="${GITHUB_RUN_NUMBER:-1}"
if [[ ! "$TRACK_BUILD" =~ ^[0-9]+$ ]]
then
    echo "The CI build number must be numeric." >&2
    exit 1
fi
cargo build --release --locked --bins
TRACK_TARGET="${CARGO_TARGET_DIR:-$TRACK_ROOT/target}"
mkdir -p dist
TRACK_STAGE="$(mktemp -d "$TRACK_ROOT/dist/.build.XXXXXX")"
TRACK_APP="$TRACK_STAGE/TrackPeek.app"
TRACK_EXT="$TRACK_APP/Contents/PlugIns/TrackPeek.appex"
mkdir -p "$TRACK_APP/Contents/MacOS" "$TRACK_EXT/Contents/MacOS" \
    "$TRACK_APP/Contents/Resources" "$TRACK_EXT/Contents/Resources"
cp "$TRACK_TARGET/release/TrackPeek" "$TRACK_APP/Contents/MacOS/TrackPeek"
cp "$TRACK_TARGET/release/TrackPeekExtension" "$TRACK_EXT/Contents/MacOS/TrackPeekExtension"
cp config/App-Info.plist "$TRACK_APP/Contents/Info.plist"
cp config/Preview-Info.plist "$TRACK_EXT/Contents/Info.plist"
cp config/PrivacyInfo.xcprivacy "$TRACK_APP/Contents/Resources/"
cp config/PrivacyInfo.xcprivacy "$TRACK_EXT/Contents/Resources/"
for TRACK_PLIST in "$TRACK_APP/Contents/Info.plist" "$TRACK_EXT/Contents/Info.plist"
do
    /usr/libexec/PlistBuddy -c "Set :CFBundleShortVersionString $TRACK_VERSION" "$TRACK_PLIST"
    /usr/libexec/PlistBuddy -c "Set :CFBundleVersion $TRACK_BUILD" "$TRACK_PLIST"
done
cp LICENSE "$TRACK_APP/Contents/Resources"
cp config/TrackPeek.icns "$TRACK_APP/Contents/Resources"
TRACK_SYSROOT="$(rustc --print sysroot)"
cp "$TRACK_SYSROOT/share/doc/rust/COPYRIGHT-library.html" "$TRACK_APP/Contents/Resources/RustStandardLibraryNotices.html"
cargo run --locked --quiet --example license-notices -- "$TRACK_APP/Contents/Resources/ThirdPartyNotices.txt"
TRACK_SIGNING_IDENTITY="${SIGNING_IDENTITY:--}"
TRACK_SIGNING_FLAGS=(--force --sign "$TRACK_SIGNING_IDENTITY" --options runtime)
if [[ "$TRACK_SIGNING_IDENTITY" == - ]]
then
    TRACK_SIGNING_FLAGS+=(--timestamp=none)
else
    TRACK_SIGNING_FLAGS+=(--timestamp)
fi
codesign "${TRACK_SIGNING_FLAGS[@]}" --entitlements config/preview.entitlements "$TRACK_EXT"
codesign "${TRACK_SIGNING_FLAGS[@]}" --entitlements config/app.entitlements "$TRACK_APP"
bash tools/check-bundle.sh "$TRACK_APP"
TRACK_ZIP="TrackPeek-$TRACK_VERSION-macos-arm64.zip"
ditto -c -k --sequesterRsrc --keepParent "$TRACK_APP" "$TRACK_STAGE/$TRACK_ZIP"
ditto -x -k "$TRACK_STAGE/$TRACK_ZIP" "$TRACK_STAGE/extracted"
bash tools/check-bundle.sh "$TRACK_STAGE/extracted/TrackPeek.app"
cd "$TRACK_STAGE"
shasum -a 256 "$TRACK_ZIP" > "$TRACK_ZIP.sha256"
shasum -a 256 -c "$TRACK_ZIP.sha256"
cd "$TRACK_ROOT"
rm -rf "$TRACK_ROOT/dist/TrackPeek.app"
mv "$TRACK_APP" "$TRACK_ROOT/dist/TrackPeek.app"
mv "$TRACK_STAGE/$TRACK_ZIP" "$TRACK_STAGE/$TRACK_ZIP.sha256" "$TRACK_ROOT/dist/"
bash tools/check-bundle.sh "$TRACK_ROOT/dist/TrackPeek.app"
echo "Built dist/TrackPeek.app and dist/$TRACK_ZIP"

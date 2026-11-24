#!/bin/bash
set -euo pipefail
TRACK_APP="${1:?Usage: bash tools/check-bundle.sh path/to/TrackPeek.app}"
TRACK_EXT="$TRACK_APP/Contents/PlugIns/TrackPeek.appex"
TRACK_APP_ID="$(/usr/libexec/PlistBuddy -c 'Print :CFBundleIdentifier' "$TRACK_APP/Contents/Info.plist")"
TRACK_EXT_ID="$(/usr/libexec/PlistBuddy -c 'Print :CFBundleIdentifier' "$TRACK_EXT/Contents/Info.plist")"
TRACK_POINT="$(/usr/libexec/PlistBuddy -c 'Print :NSExtension:NSExtensionPointIdentifier' "$TRACK_EXT/Contents/Info.plist")"
test "$TRACK_APP_ID" = io.github.tan4ek.trackpeek
test "$TRACK_EXT_ID" = io.github.tan4ek.trackpeek.preview
test "$TRACK_POINT" = com.apple.quicklook.preview
test -x "$TRACK_APP/Contents/MacOS/TrackPeek"
test -x "$TRACK_EXT/Contents/MacOS/TrackPeekExtension"
test "$(/usr/libexec/PlistBuddy -c 'Print :CFBundleIconFile' "$TRACK_APP/Contents/Info.plist")" = TrackPeek.icns
test -s "$TRACK_APP/Contents/Resources/TrackPeek.icns"
test -s "$TRACK_APP/Contents/Resources/LICENSE"
test -s "$TRACK_APP/Contents/Resources/ThirdPartyNotices.txt"
test -s "$TRACK_APP/Contents/Resources/RustStandardLibraryNotices.html"
TRACK_PRIVACY="$TRACK_APP/Contents/Resources/PrivacyInfo.xcprivacy"
TRACK_EXT_PRIVACY="$TRACK_EXT/Contents/Resources/PrivacyInfo.xcprivacy"
plutil -lint -- "$TRACK_PRIVACY" "$TRACK_EXT_PRIVACY"
cmp -s "$TRACK_PRIVACY" "$TRACK_EXT_PRIVACY"
test "$(lipo -archs "$TRACK_APP/Contents/MacOS/TrackPeek")" = arm64
test "$(lipo -archs "$TRACK_EXT/Contents/MacOS/TrackPeekExtension")" = arm64
test "$(/usr/libexec/PlistBuddy -c 'Print :NSExtension:NSExtensionAttributes:QLSupportedContentTypes:0' "$TRACK_EXT/Contents/Info.plist")" = com.topografix.gpx
test "$(/usr/libexec/PlistBuddy -c 'Print :NSExtension:NSExtensionAttributes:QLSupportedContentTypes:1' "$TRACK_EXT/Contents/Info.plist")" = public.fit
test "$(/usr/libexec/PlistBuddy -c 'Print :NSExtension:NSExtensionAttributes:QLSupportedContentTypes:2' "$TRACK_EXT/Contents/Info.plist")" = com.garmin.fit
test "$(/usr/libexec/PlistBuddy -c 'Print :NSExtension:NSExtensionAttributes:QLSupportedContentTypes:3' "$TRACK_EXT/Contents/Info.plist")" = com.garmin.tcx
test "$(/usr/libexec/PlistBuddy -c 'Print :CFBundleDocumentTypes:0:LSItemContentTypes:3' "$TRACK_APP/Contents/Info.plist")" = com.garmin.tcx
test "$(/usr/libexec/PlistBuddy -c 'Print :CFBundleShortVersionString' "$TRACK_APP/Contents/Info.plist")" = "$(/usr/libexec/PlistBuddy -c 'Print :CFBundleShortVersionString' "$TRACK_EXT/Contents/Info.plist")"
codesign --verify --deep --strict "$TRACK_APP"
echo "Verified Track Peek bundle: $TRACK_APP"

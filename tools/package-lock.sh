# Shared by build.sh and notarize.sh; output replacement must not overlap.
mkdir -p "$TRACK_ROOT/dist"
TRACK_LOCK="$TRACK_ROOT/dist/.packaging-lock"
if ! mkdir "$TRACK_LOCK" 2>/dev/null
then
    echo "Cannot acquire dist lock. Another build or notarization may be running." >&2
    exit 1
fi
TRACK_STAGE=""
track_cleanup() {
    if [[ -n "$TRACK_STAGE" ]]
    then
        rm -rf "$TRACK_STAGE"
    fi
    rmdir "$TRACK_LOCK"
}
trap track_cleanup EXIT

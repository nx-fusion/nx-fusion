#!/bin/sh
# Packages target/<TARGET>/release/<BIN> into <BIN>-<PLATFORM>-v<VERSION>.zip
# in the current folder. VERSION comes from Cargo.toml so the file name always
# matches the version the app shows in its header.
set -eu

: "${BIN:=nx-fusion}"
: "${TARGET:?TARGET is required}"
: "${PLATFORM:?PLATFORM is required}"
EXE_SUFFIX="${EXE_SUFFIX:-}"

VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -n 1)
[ -n "$VERSION" ] || { echo "no version in Cargo.toml" >&2; exit 1; }

DIST=dist
rm -rf "$DIST" && mkdir -p "$DIST"
cp "target/$TARGET/release/$BIN$EXE_SUFFIX" "$DIST/"
cp README.md "$DIST/"

# Optional: ship the nx-fusion nstool build next to the app so a fresh install
# works without downloading anything.
if [ -n "${NSTOOL_BIN:-}" ]; then
    [ -f "$NSTOOL_BIN" ] || { echo "NSTOOL_BIN=$NSTOOL_BIN does not exist" >&2; exit 1; }
    cp "$NSTOOL_BIN" "$DIST/"
    # The release archive keeps the nstool and dependency licenses either in a
    # licenses/ folder or next to the binary; accept both layouts.
    lic="${NSTOOL_LICENSES:-}"
    [ -d "$lic" ] || lic=$(dirname "$NSTOOL_BIN")
    mkdir -p "$DIST/licenses"
    find "$lic" -maxdepth 1 -type f -name '*LICENSE*' -exec cp {} "$DIST/licenses/" \;
fi

case "$PLATFORM" in
    linux-*)
        cp assets/icon.png "$DIST/com.nxfusion.app.png"
        cp assets/com.nxfusion.app.desktop "$DIST/"
        ;;
    osx-*)
        APP="$DIST/NX Fusion.app/Contents"
        mkdir -p "$APP/MacOS" "$APP/Resources"
        cp "target/$TARGET/release/$BIN$EXE_SUFFIX" "$APP/MacOS/nx-fusion"
        cp assets/icon.icns "$APP/Resources/icon.icns"
        sed "s/@VERSION@/$VERSION/g" assets/Info.plist > "$APP/Info.plist"
        ;;
esac

ZIP="$BIN-$PLATFORM-v$VERSION.zip"
rm -f "$ZIP"
(cd "$DIST" && zip -qr "../$ZIP" .)
rm -rf "$DIST"
echo "wrote $ZIP"

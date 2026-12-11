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

ZIP="$BIN-$PLATFORM-v$VERSION.zip"
rm -f "$ZIP"
(cd "$DIST" && zip -qr "../$ZIP" .)
rm -rf "$DIST"
echo "wrote $ZIP"

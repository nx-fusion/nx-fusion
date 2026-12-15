#!/usr/bin/env bash
# Create the release if needed, then upload this platform's assets.
# Called by each build job so a slow runner cannot hold back the others.
set -euo pipefail

tag="${1:?usage: publish-release.sh <tag> <file>...}"
shift
repo="${GITHUB_REPOSITORY:?GITHUB_REPOSITORY is not set}"

if ! gh release view "$tag" --repo "$repo" >/dev/null 2>&1; then
  # Another job may create it at the same moment; either way the upload below wins.
  gh release create "$tag" --repo "$repo" \
    --title "NX Fusion $tag" \
    --generate-notes \
    --verify-tag || true
fi

gh release upload "$tag" --repo "$repo" --clobber "$@"

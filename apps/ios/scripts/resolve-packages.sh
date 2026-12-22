#!/usr/bin/env bash
# Resolves the Swift packages before anything is built (ios.yml, codeql-mobile.yml).
#
# A binary target (Sentry's XCFramework) is downloaded from GitHub, and that download sometimes
# times out. A run that failed downloading or cloning is retried, at most ATTEMPTS times; every
# other error (a bad manifest, a checksum mismatch) fails at once. The packages land in
# build/DerivedData, the path the builds use.
#
# Usage: scripts/resolve-packages.sh   (from apps/ios, after `xcodegen generate`)
set -euo pipefail

readonly ATTEMPTS=4
readonly RETRY_DELAY_SECONDS="${RETRY_DELAY_SECONDS:-20}"
readonly DOWNLOAD_ERRORS='downloadError|failed downloading|[Ff]ailed to clone|fetch updates|request timed out|network connection was lost|[Cc]ould not resolve host'

log="build/resolve-packages.log"
mkdir -p build

for ((attempt = 1; attempt <= ATTEMPTS; attempt++)); do
  if xcodebuild -resolvePackageDependencies -project TeamCraft.xcodeproj -scheme TeamCraft \
    -derivedDataPath build/DerivedData >"$log" 2>&1; then
    tail -n 30 "$log"
    exit 0
  fi
  tail -n 60 "$log"
  if ((attempt == ATTEMPTS)) || ! grep -qE "$DOWNLOAD_ERRORS" "$log"; then
    break
  fi
  echo "::warning::Downloading a Swift package failed (attempt ${attempt} of ${ATTEMPTS}); retrying."
  sleep $((attempt * RETRY_DELAY_SECONDS))
done

echo "::error::Resolving the Swift packages failed."
exit 1

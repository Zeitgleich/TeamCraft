#!/usr/bin/env bash
# Runs the unit tests on a CI simulator (ios.yml), #2699, #2815.
#
# The runner's simulator sometimes isn't ready when xcodebuild starts the test host: its service
# hub ("com.apple.instruments.deviceservice.lockdown") times out after 120 s, and the test host is
# killed before the test runner connects ("operation never finished bootstrapping"). Or the
# simulator's service dies while the app is installed ("Mach error -308 - server died"). So the
# simulator is booted and waited for first, and a run that died in one of these ways, before any
# test started, is retried once on a freshly booted simulator. A failing test is never retried.
#
# Usage: scripts/ci-test.sh <simulator udid>   (from apps/ios)
set -euo pipefail

udid="$1"
log="build/ci-test.log"
mkdir -p build

boot() {
  # `boot` fails on an already booted device; that is fine.
  xcrun simctl boot "$udid" 2>/dev/null || true
  # Waits until the simulator's services are up, not just until it is booted.
  xcrun simctl bootstatus "$udid" -b
}

run_tests() {
  local bundle="$1"
  rm -rf "$bundle"
  set +e
  xcodebuild test -project TeamCraft.xcodeproj -scheme TeamCraft \
    -destination "id=$udid,arch=arm64" \
    -skip-testing:TeamCraftUITests \
    -derivedDataPath build/DerivedData -resultBundlePath "$bundle" \
    CODE_SIGNING_ALLOWED=NO CODE_SIGN_IDENTITY="" >"$log" 2>&1
  local status=$?
  set -e
  tail -n 200 "$log"
  return "$status"
}

died_before_tests() {
  grep -qE "never finished bootstrapping|Lost pending connection to the test runner|failed to bless service hub|Failed to install or launch the test runner|Mach error -308" "$log" &&
    # What XCTest and Swift Testing print once a test runs.
    ! grep -qE "Test (Suite|Case) '.*' started|◇ Test " "$log"
}

boot
if run_tests build/TeamCraft.xcresult; then
  exit 0
fi
if ! died_before_tests; then
  exit 1
fi
echo "::warning::The simulator or the test host died before any test started (#2699, #2815); retrying once on a rebooted simulator."
if [[ -e build/TeamCraft.xcresult ]]; then mv build/TeamCraft.xcresult build/TeamCraft-attempt1.xcresult; fi
cp "$log" build/ci-test-attempt1.log
xcrun simctl shutdown "$udid" || true
boot
run_tests build/TeamCraft.xcresult

#!/usr/bin/env bash
# Runs the tests of builds' iOS shots harness on the booted simulator whose id
# is in BUILDS_SIMULATOR. builds holds this Mac's simulator lock and sets the
# variable:
#
#   scripts/builds/target/debug/builds simulator run -- scripts/shots/harness-tests/ios/test.sh
#
# The project is generated from project.yml into .build, a build folder
# (.build-dirs), with Xcode's derived data beside it.
set -euo pipefail

if [[ -z "${BUILDS_SIMULATOR:-}" ]]; then
    echo "BUILDS_SIMULATOR names no simulator: run this through" >&2
    echo "builds simulator run, which boots builds' device and sets it." >&2
    exit 2
fi

cd "$(dirname "$0")"
mkdir -p .build
# .build is a link to the checkout's build root. Xcode reads the project's
# paths from where the project is, so XcodeGen writes them from there too.
BUILD="$(cd .build && pwd -P)"
xcodegen --quiet --spec project.yml --project "$BUILD"
xcodebuild test -project "$BUILD/ShotHarness.xcodeproj" \
    -scheme ShotHarness -derivedDataPath "$BUILD/derivedData" \
    -destination "id=$BUILDS_SIMULATOR" CODE_SIGNING_ALLOWED=NO

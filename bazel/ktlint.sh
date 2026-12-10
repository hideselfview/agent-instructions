#!/bin/bash
# The pinned ktlint on the pinned JDK, with the words after the program.
set -euo pipefail
runfiles="${RUNFILES_DIR:-$0.runfiles}"
exec "$runfiles/rules_java++toolchains+remotejdk17_macos_aarch64/bin/java" \
    -jar "$runfiles/+http_file+ktlint/file/downloaded" "$@"

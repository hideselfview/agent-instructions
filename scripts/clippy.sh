#!/bin/sh
# Lints the Rust crate in the folder <crate dir> (relative to the repo) with
# plain cargo, as the hook does until this repo builds under Bazel.
set -eu
[ $# -eq 1 ] || {
    echo "usage: $0 <crate dir>" >&2
    exit 2
}
cd "$(dirname "$0")/.."
cd "$1"
exec cargo clippy --all-targets -- -D warnings

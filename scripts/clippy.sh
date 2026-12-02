#!/bin/sh
# Lints the Rust crate in the folder <crate dir> (relative to the repo) through
# `builds cargo`, which runs it on the host with the most free cores and builds
# through sccache. The crate's folder is the working directory, not a
# --manifest-path argument, because `builds cargo` keeps a command with a path
# argument on this Mac (`builds help`, CARGO).
set -eu
[ $# -eq 1 ] || {
    echo "usage: $0 <crate dir>" >&2
    exit 2
}
cd "$(dirname "$0")/.."
cd "$1"
exec builds cargo clippy --all-targets -- -D warnings

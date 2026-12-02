#!/bin/sh
# Lints the Rust crate in the folder <crate dir> (relative to the repo) for
# Linux, through `builds cargo`, as clippy.sh lints it for this Mac, so that
# code that only a Linux host compiles (the `target_os = "linux"` files, and
# the code and tests that macOS-only parts leave out) compiles and passes
# clippy before it lands. The crate's rust-toolchain.toml names the target, which
# builds installs on every host before cargo runs.
#
# A check compiles and links nothing, but a dependency's build script that
# compiles C (the bundled SQLite) needs a C compiler for Linux, which a Mac
# lacks. The check never uses what those scripts build, so their C compiler and
# archiver are `true`, which compiles and archives nothing.
set -eu
[ $# -eq 1 ] || {
    echo "usage: $0 <crate dir>" >&2
    exit 2
}
cd "$(dirname "$0")/.."
cd "$1"
exec builds cargo clippy --all-targets --target x86_64-unknown-linux-gnu \
    --config 'env.CC_x86_64_unknown_linux_gnu="true"' \
    --config 'env.AR_x86_64_unknown_linux_gnu="true"' \
    -- -D warnings

#!/usr/bin/env bash
# Tests `builds cargo`, its record of the build copies it uses and the pruning
# of cargo's git checkouts (`builds units`) on a scratch cargo workspace in a
# temporary folder: nothing here touches the build volume.

set -euo pipefail

# cargo_units.rs runs this with BUILDS_BIN set to the built `builds`, TOOLCHAIN
# set to the Rust toolchain every cargo here runs, and LAYOUT set to the
# layout that toolchain's cargo writes: shared (.fingerprint beside deps,
# cargo before 1.100) or unit-folders (build/<package>/<hash>/, cargo 1.100
# on).
builds="${BUILDS_BIN:?run through cargo test --test cargo_units}"
export RUSTUP_TOOLCHAIN="${TOOLCHAIN:?run through cargo test --test cargo_units}"
layout="${LAYOUT:?run through cargo test --test cargo_units}"
export UNITS_CMD="$builds units"
units() { $UNITS_CMD "$@"; }
scratch="$(mktemp -d "${TMPDIR:?}/units.XXXXXX")"
trap 'rm -rf "$scratch"' EXIT
ws="$scratch/ws"
profile="$ws/target/debug"

fail() { echo "FAIL: $*" >&2; exit 1; }

# A library with a build script, and a crate above it with a library that is
# also a staticlib and a cdylib, as bae-bridge is (its outputs carry no hash),
# a binary, an example, an integration test and a doctest. Both compile
# incrementally, as path packages do by default, and keep their object files
# beside their outputs (split-debuginfo "unpacked", macOS's default).
mkdir -p "$ws/dep/src" "$ws/app/src/bin" "$ws/app/tests" "$ws/app/examples"
cat > "$ws/Cargo.toml" <<'EOF'
[workspace]
members = ["dep", "app"]
resolver = "2"
EOF
cat > "$ws/dep/Cargo.toml" <<'EOF'
[package]
name = "dep"
version = "0.1.0"
edition = "2021"
EOF
echo 'fn main() { println!("cargo:rerun-if-changed=build.rs"); }' > "$ws/dep/build.rs"
cat > "$ws/dep/src/lib.rs" <<'EOF'
pub fn answer() -> u32 { 42 }

/// Panics on zero, from a frame in this rlib.
#[inline(never)]
pub fn nonzero(n: u32) -> u32 {
    if n == 0 {
        panic!("zero");
    }
    n
}
EOF
cat > "$ws/app/Cargo.toml" <<'EOF'
[package]
name = "app"
version = "0.1.0"
edition = "2021"

[dependencies]
dep = { path = "../dep" }

[lib]
crate-type = ["lib", "staticlib", "cdylib"]
EOF
cat > "$ws/app/src/lib.rs" <<'EOF'
/// The answer.
///
/// ```
/// assert_eq!(app::answer(), 42);
/// ```
pub fn answer() -> u32 { dep::answer() }

#[cfg(test)]
mod tests {
    #[test]
    fn answer_is_42() { assert_eq!(super::answer(), 42); }

    #[test]
    fn panics_in_dep() { dep::nonzero(0); }
}
EOF
echo 'fn main() { println!("hello {}", app::answer()); }' > "$ws/app/src/bin/hello.rs"
echo '#[test] fn answer_through_the_crate() { assert_eq!(app::answer(), 42); }' > "$ws/app/tests/it.rs"
echo 'fn main() { println!("example {}", app::answer()); }' > "$ws/app/examples/ex.rs"

cd "$ws"
# The workspace's Cargo.lock, as a repo commits it: builds cargo runs cargo
# with --locked.
cargo generate-lockfile -q
# builds cargo has cargo link with builds-linker (linker.rs), and cargo
# rebuilds every unit it links when the linker changes; so the workspace
# links with it too, and a plain cargo build is up to date after a builds
# cargo build of the same sources.
mkdir .cargo
printf '[target.%s]\nlinker = "%s"\n' "$(rustc -vV | sed -n 's/^host: //p')" "$HOME/.local/bin/builds-linker" > .cargo/config.toml

# Bumps dep's version from $1 to $2 and updates Cargo.lock to match, as the
# commit that bumps it would.
bump() {
    sed -i '' "s/^version = \"$1\"/version = \"$2\"/" dep/Cargo.toml
    cargo update -q -w
}

# Every build these tests use, through builds cargo or plain cargo ($1).
build_all() {
    "$@" build --all-targets -q
    "$@" doc --no-deps -q
    "$@" test -q -- answer > /dev/null
}

# Moves every time under the workspace back <days>, as if that long had
# passed since the last build, keeping each file's time relative to the others.
age() {
    python3 - "$1" "$ws" <<'PY'
import os, sys
delta = int(float(sys.argv[1]) * 86400 * 1e9)
for root, dirs, files in os.walk(sys.argv[2]):
    for path in [root] + [os.path.join(root, name) for name in dirs + files]:
        st = os.lstat(path)
        os.utime(path, ns=(st.st_atime_ns - delta, st.st_mtime_ns - delta), follow_symlinks=False)
PY
}

# The fingerprint folder of every unit in the profile folder, in either
# layout: .fingerprint/<package>-<hash> or build/<package>/<hash>/fingerprint.
fingerprints() {
    {
        [ ! -d "$profile/.fingerprint" ] || find "$profile/.fingerprint" -mindepth 1 -maxdepth 1 "$@"
        [ ! -d "$profile/build" ] || find "$profile/build" -mindepth 3 -maxdepth 3 -type d -name fingerprint "$@"
    } | sort
}
recent() { fingerprints -newermt "$(date -v-1d '+%Y-%m-%d %H:%M')"; }
# Prints the units a cargo command ($@) rebuilt.
rebuilt() {
    cargo "$1" --message-format=json "${@:2}" 2>/dev/null \
        | python3 -c '
import json, sys
for line in sys.stdin:
    if line.startswith("{\"reason\":\"compiler-artifact\""):
        message = json.loads(line)
        if not message["fresh"]:
            print(message["target"]["name"])'
}

# builds cargo passes a program's output and its exit status through.
[ "$("$builds" cargo --cores 1 run -q --bin hello)" = "hello 42" ] || fail "cargo run's output did not pass through"
[ "$("$builds" cargo --cores 1 run -q --example ex)" = "example 42" ] || fail "an example's output did not pass through"
if "$builds" cargo --cores 1 build -q -p no-such-package 2> /dev/null; then
    fail "a failing cargo build exited 0 through builds cargo"
fi
if "$builds" cargo --cores 1 fmt 2> /dev/null; then
    fail "builds cargo ran a subcommand that neither builds nor only reads the workspace"
fi

# builds cargo runs the subcommands that only read the workspace, and passes
# their output through.
"$builds" cargo --cores 1 metadata --no-deps --format-version 1 | grep -q '"name":"app"' \
    || fail "cargo metadata's output did not pass through"
"$builds" cargo --cores 1 tree -q -p app | grep -q '── dep v0.1.0' || fail "cargo tree's output did not pass through"

# builds cargo fails on a Cargo.lock that disagrees with the manifests, and
# leaves the lock as the commit has it, for a read as for a build.
cp Cargo.lock "$scratch/Cargo.lock"
sed -i '' 's/^version = "0.1.0"/version = "0.1.9"/' dep/Cargo.toml
if "$builds" cargo --cores 1 check -q 2> /dev/null; then
    fail "builds cargo built with a Cargo.lock that disagrees with the manifests"
fi
cmp -s Cargo.lock "$scratch/Cargo.lock" || fail "builds cargo changed a stale Cargo.lock"
if "$builds" cargo --cores 1 tree -q 2> /dev/null; then
    fail "builds cargo read the workspace with a Cargo.lock that disagrees with the manifests"
fi
cmp -s Cargo.lock "$scratch/Cargo.lock" || fail "a read through builds cargo changed a stale Cargo.lock"
sed -i '' 's/^version = "0.1.9"/version = "0.1.0"/' dep/Cargo.toml

# The build copies of the first version, then of a dependency bump.
build_all cargo
case "$layout" in
    shared) [ -d "$profile/.fingerprint" ] && [ ! -d "$profile/build/dep" ] \
        || fail "$TOOLCHAIN's cargo did not write shared folders: $(ls "$profile")" ;;
    unit-folders) [ ! -e "$profile/.fingerprint" ] && [ -n "$(fingerprints)" ] \
        || fail "$TOOLCHAIN's cargo did not write unit folders: $(ls "$profile")" ;;
    *) fail "LAYOUT is $layout, not shared or unit-folders" ;;
esac
bump 0.1.0 0.1.1
build_all cargo
all="$(fingerprints)"

# A build that finds everything up to date writes nothing `builds units`
# could read its use from. Cargo 1.100 records the newest time of a path
# package's files in its documentation's fingerprint, so after aging moves
# those times it documents the package again, once.
age 5
build_all cargo
since="$scratch/since"
touch "$since"
build_all cargo
written="$(fingerprints -newer "$since")"
[ -z "$written" ] || fail "an up-to-date build wrote in a fingerprint folder: $(for dir in $written; do ls -la "$dir"; done)"

# builds cargo records the use of every unit the bumped build uses, rebuilt
# or not, and of none of the first version's.
build_all "$builds" cargo --cores 1
used="$(recent)"
[ -n "$used" ] || fail "builds cargo recorded no use"
old="$(comm -23 <(echo "$all") <(echo "$used"))"
[ -n "$old" ] || fail "the dependency bump left no old build copies"
[ -z "$(rebuilt build --all-targets)" ] || fail "recording use made cargo rebuild"

# A caller that names a JSON message format gets cargo's messages on its
# stdout, as from cargo itself, and builds still records the units they
# report; a format that is no JSON leaves builds nothing to record, so builds
# refuses it.
for format in json json-diagnostic-rendered-ansi; do
    age 5
    said="$("$builds" cargo --cores 1 check --message-format="$format" 2> /dev/null)"
    grep -q '^{"reason":"compiler-artifact"' <<< "$said" \
        || fail "--message-format=$format passed no compiler-artifact message through: $said"
    grep -q '^{"reason":"build-finished"' <<< "$said" \
        || fail "--message-format=$format passed no build-finished message through: $said"
    [ -n "$(recent)" ] || fail "builds cargo recorded no use in a run with --message-format=$format"
done
if "$builds" cargo --cores 1 check -q --message-format=short 2> /dev/null; then
    fail "builds cargo ran cargo with a message format it cannot record from"
fi

cd "$scratch/ws"
ws="$scratch/ws"
profile="$ws/target/debug"

# Cargo's git checkouts no Cargo.lock pins go; pinned ones, and the git
# databases, stay. A cargo holding the package cache keeps them all.
home="$scratch/cargo-home"
pinned=04561fe49ad0d5646b41dd3d213d029f566035c7
mkdir -p "$home/git/checkouts/coven-f7c984c541c70e3c/04561fe" "$home/git/checkouts/coven-f7c984c541c70e3c/c24cf1d" \
    "$home/git/checkouts/other-2dad6eb5752945c7/c0649fc" "$home/git/db/coven-f7c984c541c70e3c"
printf '[[package]]\nname = "coven"\nsource = "git+https://github.com/bae-fm/coven?rev=%s#%s"\n' "$pinned" "$pinned" > "$scratch/Cargo.lock"
checkouts() { (cd "$home/git" && { find checkouts -mindepth 2 -maxdepth 2; find db -mindepth 1 -maxdepth 1; } | sort); }
python3 - "$home/.package-cache" - "$home" "$scratch/Cargo.lock" <<'PY'
import fcntl, os, shlex, subprocess, sys
fd = os.open(sys.argv[1], os.O_RDWR | os.O_CREAT)
fcntl.flock(fd, fcntl.LOCK_EX)
result = subprocess.run(shlex.split(os.environ["UNITS_CMD"]) + ["git-checkouts", sys.argv[3], "0", sys.argv[4]], capture_output=True, text=True)
assert "a cargo holds its package cache" in result.stderr, result.stderr
PY
[ "$(checkouts | wc -l)" -eq 4 ] || fail "pruning git checkouts deleted while a cargo held the package cache: $(checkouts)"
units git-checkouts "$home" 0 "$scratch/Cargo.lock" > /dev/null 2>&1
[ "$(checkouts)" = "$(printf '%s\n' checkouts/coven-f7c984c541c70e3c/04561fe db/coven-f7c984c541c70e3c)" ] \
    || fail "pruning git checkouts left $(checkouts)"

# builds cargo runs a build verbose to read why each unit compiled, and shows
# the caller what cargo prints without -v: a changed unit's `Compiling` line,
# and neither a `Dirty` or `Fresh` line nor the compiler's command line.
cd "$ws"
echo "pub const CHANGED: u32 = 1;" >> dep/src/lib.rs
printed="$("$builds" cargo --cores 1 build -p dep 2>&1 > /dev/null)"
grep -q 'Compiling dep v' <<< "$printed" || fail "a build of a changed unit printed no Compiling line: $printed"
if grep -Eq '(Dirty|Fresh) |Running `' <<< "$printed"; then
    fail "builds cargo showed the caller the lines its own -v added: $printed"
fi
# A caller that names -v gets them.
echo "pub const CHANGED_AGAIN: u32 = 2;" >> dep/src/lib.rs
printed="$("$builds" cargo --cores 1 build -v -p dep 2>&1 > /dev/null)"
grep -Eq 'Dirty dep v.*: ' <<< "$printed" || fail "a caller's -v showed no Dirty line: $printed"

echo "ok"

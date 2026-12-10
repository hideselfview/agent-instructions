"""Formats named files of the repo (the check convention's //:format).

Usage: bazel run //:format -- [--check] <file>...

Each path is relative to the repo's top. A Markdown file goes through
mdformat (.mdformat.toml), a Rust file through rustfmt, a Swift file through
swift-format and a Kotlin file through ktlint, each with the style files
above it. A file that can change the Bazel build files also runs the BUILD
generator (coven's tools/bazel-build-gen), so they stay current: a
Cargo.toml, Cargo.lock, BUILD.bazel or .bazelignore (they make the crates'
targets and the package list), or the generator's settings, rewrites every
file it writes. A Rust file that is new or gone, or holds what the generator
reads, rewrites only its own crate's BUILD file. A file no step takes is left
alone.

Without --check, it changes the files in place and prints each file it
changed, generated ones included, one path per line. With --check, it changes
nothing, prints each file it would change and exits 1 when there is one.

The variables name each program's path (bazel/format.bzl).
"""

import os
import re
import subprocess
import sys
from pathlib import Path

# What in a Rust file the generator reads: the files it includes, the modules
# it names by path or declares in a build script, and the code a crate compiles
# only without a feature.
GENERATOR_READS = re.compile(r"include_(?:str|bytes)!|#\[path\b|not\(feature|^\s*(?:pub )?mod \w+;", re.MULTILINE)


def workspace_input(path):
    """Whether the file can change every crate's Bazel files."""
    return (
        Path(path).name in ("Cargo.toml", "Cargo.lock", "BUILD.bazel", ".bazelignore")
        or path == "bazel/build_gen_config.py"
    )


def crate_input(root, path):
    """Whether a Rust file can change its own crate's BUILD file: it is new or
    gone, or it holds what the generator reads."""
    if not path.endswith(".rs"):
        return False
    full = root / path
    if not full.is_file():
        return True
    in_head = subprocess.run(
        ["git", "cat-file", "-e", f"HEAD:{path}"], cwd=root, stderr=subprocess.DEVNULL
    ).returncode == 0
    return not in_head or GENERATOR_READS.search(full.read_text(encoding="utf-8")) is not None


def changed_files(root):
    """The files git sees as changed or new, with their contents."""
    out = subprocess.run(
        ["git", "status", "--porcelain", "-z", "--untracked-files=all"],
        cwd=root,
        stdout=subprocess.PIPE,
        check=True,
        text=True,
    ).stdout
    paths = [entry[3:] for entry in out.split("\0") if entry]
    return {path: (root / path).read_bytes() for path in paths if (root / path).is_file()}


# For each suffix: the words that format files in place. Each program but
# rustfmt and mdformat reads its style from the files above the one it formats.
FORMATTERS = {
    ".md": lambda: [os.environ["MDFORMAT"]],
    ".rs": lambda: [os.environ["RUSTFMT"]],
    ".swift": lambda: ["xcrun", "swift-format", "format", "-i"],
    ".kt": lambda: [os.environ["KTLINT"], "-F", "--relative"],
}


def formatted(root, suffix, files, check):
    """Formats <files> of one suffix and returns those it changed, or, with
    <check>, would change."""
    before = {f: (root / f).read_bytes() for f in files}
    result = subprocess.run(FORMATTERS[suffix]() + files, cwd=root)
    changed = [f for f in files if (root / f).read_bytes() != before[f]]
    if check:
        for f in changed:
            (root / f).write_bytes(before[f])
    if result.returncode != 0:
        sys.exit(result.returncode)
    return changed


def main():
    args = sys.argv[1:]
    check = "--check" in args
    files = [a for a in args if a != "--check"]
    root = Path(os.environ["BUILD_WORKSPACE_DIRECTORY"])
    changes = []

    for suffix in FORMATTERS:
        picked = [f for f in files if f.endswith(suffix) and (root / f).is_file()]
        if picked:
            changes += formatted(root, suffix, picked, check)

    whole = any(workspace_input(f) for f in files)
    crates = [f for f in files if f.startswith("scripts/") and crate_input(root, f)]
    if whole or crates:
        before = changed_files(root)
        generate = [sys.executable, os.environ["BUILD_GEN"], "--root", str(root)]
        if not whole:
            generate += ["--crates-of"] + crates
        if check:
            result = subprocess.run(generate + ["--check"], cwd=root, stderr=subprocess.PIPE, text=True)
            lines = result.stderr.splitlines()
            if result.returncode != 0 and not (lines and lines[0].startswith("These Bazel files differ")):
                sys.exit(result.stderr)
            if result.returncode != 0:
                changes += [line.strip() for line in lines[1:] if line.strip()]
        else:
            subprocess.run(generate, cwd=root, check=True)
            after = changed_files(root)
            # A file the generator put back as git has it leaves the list.
            changes += [path for path in before.keys() | after.keys() if before.get(path) != after.get(path)]

    for path in sorted(set(changes)):
        print(path)
    if check and changes:
        sys.exit(1)


main()

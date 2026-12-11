"""agent-instructions' workspace as coven's tools/bazel-build-gen/gen.py
builds it (the names gen.py's Settings lists). gen.py defines Config, HOST and
ROOT."""

# Every crate's tests, on this Mac. The Linux triples give each third-party
# crate targets that build for Linux (x86-64 on the cloud boxes), where
# //bazel/config:rust_exec=linux compiles proc macros.
CONFIGS = [
    Config(  # noqa: F821
        "dev",
        [HOST, "aarch64-unknown-linux-gnu", "x86_64-unknown-linux-gnu"],  # noqa: F821
        ["--workspace"],
        edges="normal,build,dev",
        what="cargo test --workspace on this Mac",
    ),
]

# build.rs names the sources builds is built from (build_source.rs): builds'
# own, which every build script reads, the two libraries' and the workspace's.
BUILD_SCRIPT_DATA = {
    "builds": '["//:Cargo.toml", "//:Cargo.lock", "//scripts/boards:files", "//scripts/shots:files"]',
}

# Every test target runs through bazel/rust_tests.py, builds' one process each.
RUST_TEST_LOAD = "//bazel:rust_test.bzl"

# The whole test runs of builds and the shots checker take minutes.
TEST_SIZES = {"builds": "large", "shots": "large"}

# The repo's files the tests read besides their crates': the rules builds'
# review tests load, and the boards the shots tests draw.
TEST_DATA = {
    "builds": ["//:rule_files"],
    "shots": ["//:design_files"],
}

# The styles of the shots harnesses' Swift and Kotlin.
EXTRA = {
    "shots": """
filegroup(
    name = "style_files",
    srcs = [
        ".editorconfig",
        ".swift-format",
    ],
)
""",
}

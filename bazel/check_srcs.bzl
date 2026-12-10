"""The source files a check reads, by kind (the check convention).

Every package calls check_srcs(), and the top package gathers each kind from
every package as //:srcs_<kind>: a glob stops at a package's edge, so a check
that reads every file of a kind depends on the aggregate, and `rdeps` of a
file reaches every check that reads it.
"""

load("//bazel:packages.bzl", "PACKAGES")

KINDS = {
    "rs": ["**/*.rs"],
    "toml": ["**/*.toml"],
    "md": ["**/*.md"],
    "py": ["**/*.py"],
    "sh": ["**/*.sh", ".githooks/*"],
    "swift": ["**/*.swift"],
    "kt": ["**/*.kt"],
}

# Folders that hold no source of the repo.
EXCLUDED = ["target/**", ".worktrees/**"]

def check_srcs():
    """Declares check_srcs_<kind>: the package's files of each kind."""
    for kind, patterns in KINDS.items():
        native.filegroup(
            name = "check_srcs_" + kind,
            srcs = native.glob(patterns, exclude = EXCLUDED, allow_empty = True),
            visibility = ["//visibility:public"],
        )

def source_aggregates():
    """Declares srcs_<kind>: every package's files of each kind."""
    for kind in KINDS:
        native.filegroup(
            name = "srcs_" + kind,
            srcs = ["//%s:check_srcs_%s" % (package, kind) for package in PACKAGES],
            visibility = ["//visibility:public"],
        )

"""The lint aspects of `--config=check` beyond clippy's."""

load("@aspect_rules_lint//lint:shellcheck.bzl", "lint_shellcheck_aspect")

shellcheck = lint_shellcheck_aspect(
    binary = Label("//bazel:shellcheck"),
    config = Label("//:.shellcheckrc"),
)

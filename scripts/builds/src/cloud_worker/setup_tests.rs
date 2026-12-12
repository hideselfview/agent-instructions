use super::*;
use crate::testing::Scratch;

/// What `build_for_linux` says when the `builds` it runs prints <stderr> and
/// fails.
fn said_of(stderr: &str) -> String {
    let scratch = Scratch::new("setup-build");
    let builds = scratch.script("builds", &format!("cat >&2 <<'END'\n{stderr}\nEND\nexit 1"));
    build_for_linux(&builds).unwrap_err().text()
}

#[test]
fn a_refused_linux_build_names_the_refusal() {
    let said = said_of(
        "builds: builds bazel: Rust runs on the Macs (no box)\nbuilds: name the project with --project\nas in --project builds",
    );
    assert!(
        said.ends_with("name the project with --project\nas in --project builds"),
        "{said}"
    );
    assert!(!said.contains("Rust runs on"), "{said}");
}

#[test]
fn a_linux_build_that_bazel_ran_points_at_bazels_errors() {
    let said = said_of(
        "builds: builds bazel: Rust runs on the Macs (no box)\nINFO: Invocation ID: 1\nERROR: no such target",
    );
    assert!(said.contains("Bazel's errors are above"), "{said}");
    assert!(!said.contains("Rust runs on"), "{said}");
}

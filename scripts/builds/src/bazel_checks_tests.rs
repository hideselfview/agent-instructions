use super::*;
use crate::testing::Scratch;

fn strings(words: &[&str]) -> Vec<String> {
    words.iter().map(|word| word.to_string()).collect()
}

/// A repo is a Bazel repo when its top holds MODULE.bazel, and only then:
/// the hook and land run Bazel's checks there and none elsewhere.
#[test]
fn a_repo_is_a_bazel_repo_when_its_top_holds_module_bazel() {
    let scratch = Scratch::new("bazel-checks-module");
    let top = scratch.dir.join("repo");
    std::fs::create_dir_all(top.join("sub")).unwrap();
    std::fs::write(top.join("sub/MODULE.bazel"), "").unwrap();
    assert!(!is_bazel_repo(&top));
    std::fs::write(top.join("MODULE.bazel"), "").unwrap();
    assert!(is_bazel_repo(&top));
}

/// `builds checks run` passes in a repo that declares no checks, so its
/// commits go through.
#[test]
fn the_hook_of_a_repo_with_no_module_bazel_passes() {
    let scratch = Scratch::new("bazel-checks-no-module");
    let top = scratch.dir.join("repo");
    std::fs::create_dir_all(&top).unwrap();
    crate::testing::git_out(&top, &["init", "-q"]);
    let args = crate::args::Args::of(
        crate::command::Command::Checks(crate::command::checks::Run),
        &[top.display().to_string()],
    )
    .unwrap();
    cmd_run(crate::testing::unread_room(), &args).unwrap();
}

/// The hook and land test their targets with the check config, every target
/// even after one fails, and skip a target this Mac cannot build; the
/// targets come last.
#[test]
fn the_check_runs_the_check_config_over_the_targets() {
    assert_eq!(
        check_words(&strings(&["//bae-store:bae-store", "//:format_rust"])),
        [
            "--config=check",
            "--keep_going",
            "--skip_incompatible_explicit_targets",
            "//bae-store:bae-store",
            "//:format_rust",
        ]
    );
}

/// A landing analyzes without building: `--nobuild` joins the check's words,
/// before the targets.
#[test]
fn the_analysis_adds_nobuild_to_the_check_words() {
    assert_eq!(
        analysis_words(&strings(&["//a:lib"])),
        [
            "--config=check",
            "--keep_going",
            "--nobuild",
            "--skip_incompatible_explicit_targets",
            "//a:lib",
        ]
    );
}

/// Build plumbing is Bazel's and Cargo's configuration, and a BUILD file at
/// any depth; source code is none, even in a folder named like Bazel.
macro_rules! plumbing_cases {
    ($($name:ident: $path:expr => $plumbing:expr;)*) => {
        $(#[test]
        fn $name() {
            assert_eq!(is_plumbing($path), $plumbing, "{}", $path);
        })*
    };
}

plumbing_cases! {
    module_file_is_plumbing: "MODULE.bazel" => true;
    module_lock_is_plumbing: "MODULE.bazel.lock" => true;
    bazelrc_is_plumbing: ".bazelrc" => true;
    bazelrc_variant_is_plumbing: ".bazelrc.user" => true;
    bazel_folder_file_is_plumbing: "bazel/toolchains/BUILD.bazel" => true;
    module_patch_is_plumbing: "bazel/patches/rules_rust.patch" => true;
    build_bazel_is_plumbing: "bae-store/BUILD.bazel" => true;
    build_is_plumbing: "tools/BUILD" => true;
    cargo_toml_is_plumbing: "Cargo.toml" => true;
    crate_cargo_toml_is_plumbing: "bae-store/Cargo.toml" => true;
    cargo_lock_is_plumbing: "Cargo.lock" => true;
    universe_lock_is_plumbing: "cargo-bazel-lock.json" => true;
    rust_source_is_no_plumbing: "bae-store/src/lib.rs" => false;
    script_named_like_bazel_is_no_plumbing: "scripts/bazelish.rs" => false;
    folder_named_like_bazel_is_no_plumbing: "bazelish/src/lib.rs" => false;
    spec_is_no_plumbing: "spec/builds.md" => false;
    generator_is_no_plumbing: "tools/bazel-gen/gen.py" => false;
}

/// A landing builds and tests the picked targets that read a changed source
/// file, those the query's source files name, and no source file that no
/// target reads.
#[test]
fn a_landing_reads_the_labels_whose_path_changed() {
    let sources = strings(&["//a:src/lib.rs", "//a:src/other.rs", "@dep//:x.rs"]);
    assert_eq!(
        read_labels(&sources, &strings(&["a/src/lib.rs", "x.rs", "notes.txt"])),
        ["//a:src/lib.rs"]
    );
}

/// The targets that read a changed source file are those over every target
/// that read its label, and with a deleted file also the directly altered.
#[test]
fn a_landing_builds_the_picked_targets_that_read_a_changed_source() {
    assert_eq!(read_by_source("P", &[], None), None);
    assert_eq!(
        read_by_source("P", &strings(&["//a:src/lib.rs"]), None).unwrap(),
        r#"(P) intersect rdeps(//..., set("//a:src/lib.rs"))"#
    );
    assert_eq!(
        read_by_source("P", &[], Some("D")).unwrap(),
        "(P) intersect D"
    );
    assert_eq!(
        read_by_source("P", &strings(&["//a:x"]), Some("D")).unwrap(),
        r#"(P) intersect rdeps(//..., set("//a:x")) + (P) intersect D"#
    );
}

/// The core limit's query takes every altered target: one tagged `manual`
/// still runs when someone names it.
#[test]
fn the_core_limit_reads_manual_targets_too() {
    let altered = Altered::Targets {
        all: strings(&["//scripts/shots:manual_test"]),
        direct: Vec::new(),
    };
    let query = over_core_limit(&altered).unwrap();
    assert!(
        query.contains(r#"set("//scripts/shots:manual_test")"#),
        "{query}"
    );
    assert!(!query.contains("manual[,"), "{query}");
}

/// A count that a staged BUILD file takes from a .bzl file must be the one the
/// commit holds, so the hook reads the files that define the altered targets,
/// those of a change it picks no check for too.
#[test]
fn the_hook_reads_the_files_that_define_the_altered_targets() {
    let altered = Altered::Targets {
        all: strings(&["//scripts/shots:manual_test"]),
        direct: Vec::new(),
    };
    assert_eq!(
        read_by(&[], &altered).unwrap(),
        r#"buildfiles(set("//scripts/shots:manual_test"))"#
    );
    assert!(
        read_by(&strings(&["//:format_rust"]), &altered)
            .unwrap()
            .starts_with(r#"kind("source file", deps(set("//:format_rust"))) + "#)
    );
}

/// The hook formats with the check config, so that the check after it keeps
/// Bazel's analysis cache; the files come after `--`.
#[test]
fn the_format_runs_with_the_check_config() {
    assert_eq!(
        format_words(&strings(&["bae-util/src/lib.rs", "Cargo.toml"])),
        [
            "--config=check",
            "//:format",
            "--",
            "bae-util/src/lib.rs",
            "Cargo.toml",
        ]
    );
}

/// The altered targets of the tests: `//a:lib` changed itself, and `//a:t`
/// depends on it.
fn altered() -> Altered {
    Altered::Targets {
        all: strings(&["//a:lib", "//a:t"]),
        direct: strings(&["//a:lib"]),
    }
}

/// The hook takes the altered tests tagged `check`, and the rules that changed
/// themselves other than filegroups, none tagged `manual` or `no-hook`.
#[test]
fn the_hook_picks_the_altered_check_tests_and_the_rules_that_changed() {
    let all = r#"(set("//a:lib" "//a:t") except attr(tags, "[\[ ]manual[,\]]", //...))"#;
    let direct = r#"(set("//a:lib") except attr(tags, "[\[ ]manual[,\]]", //...))"#;
    let picked = format!(
        r#"attr(tags, "[\[ ]check[,\]]", tests({all})) + (kind(rule, {direct}) except kind(filegroup, {direct}))"#
    );
    assert_eq!(
        picks(&altered()).unwrap(),
        format!(
            r#"let picked = {picked} in $picked except attr(tags, "[\[ ]no-hook[,\]]", $picked)"#
        )
    );
    assert_eq!(
        sources_of(&strings(&["//:format_rust", "//bae-store:bae-store"])),
        r#"kind("source file", deps(set("//:format_rust" "//bae-store:bae-store")))"#
    );
}

/// A landing takes the altered tests tagged `check` and Rust rules, none
/// tagged `manual`, and no rule of any other kind, so it builds no app; a
/// change that alters nothing has no query.
#[test]
fn a_landing_picks_the_altered_check_tests_and_rust_rules() {
    let all = r#"(set("//a:lib" "//a:t") except attr(tags, "[\[ ]manual[,\]]", //...))"#;
    assert_eq!(
        landing_picks(&altered()).unwrap(),
        format!(r#"attr(tags, "[\[ ]check[,\]]", tests({all})) + kind("^rust_", {all})"#)
    );
    let nothing = Altered::Targets {
        all: Vec::new(),
        direct: Vec::new(),
    };
    assert_eq!(landing_picks(&nothing), None);
    assert_eq!(picks(&nothing), None);
}

/// A main repo label is its path from the top; another repo's has none.
#[test]
fn a_source_label_of_the_main_repo_is_its_path() {
    assert_eq!(
        path_of("//bae-store:src/lib.rs").as_deref(),
        Some("bae-store/src/lib.rs")
    );
    assert_eq!(path_of("//:Cargo.toml").as_deref(), Some("Cargo.toml"));
    assert_eq!(path_of("@rules_rust//rust:defs.bzl"), None);
    assert_eq!(path_of("@@rules_rust+//rust:defs.bzl"), None);
}

/// git status names a file changed after staging or never staged, and not
/// one whose change is all staged; a renamed file's old path is no entry.
#[test]
fn the_files_that_differ_from_the_index_are_the_unstaged_and_untracked_ones() {
    let status = "M  staged.rs\0 M edited.rs\0MM both.rs\0R  new.rs\0old.rs\0 D gone.rs\0?? fresh.rs\0A  added.rs\0";
    assert_eq!(
        unstaged_or_untracked(status),
        ["edited.rs", "both.rs", "gone.rs", "fresh.rs"]
    );
}

/// The refusal names the files that the checks read and that differ from
/// the index, and only those.
#[test]
fn the_refusal_names_each_input_that_differs_from_the_index() {
    let sources = strings(&["a/src/lib.rs", "a/Cargo.toml", "b/src/lib.rs"]);
    let dirty = strings(&["b/src/lib.rs", "notes.md", "a/src/lib.rs"]);
    assert_eq!(
        differing(&sources, &dirty),
        ["a/src/lib.rs", "b/src/lib.rs"]
    );
    assert!(differing(&sources, &strings(&["notes.md"])).is_empty());
}

/// The priority words of a landing's or a hook's check at <priority>.
fn check_priority(priority: Priority) -> Vec<String> {
    let invocation = test_invocation(
        Path::new("/side-1"),
        &strings(&["//a:a_test"]),
        priority,
        None,
    );
    crate::bazel::words(&invocation, "id", Path::new("/invocations/id"))
        .into_iter()
        .filter(|word| word.starts_with("--remote_execution_priority="))
        .collect()
}

/// The branch cannot land until the check ends, so its actions do not wait
/// behind agents' builds.
#[test]
fn a_check_goes_before_agents_builds() {
    assert_eq!(
        check_priority(Priority::Normal),
        ["--remote_execution_priority=2"]
    );
}

#[test]
fn a_check_goes_before_builds_of_items_placed_first() {
    assert_eq!(
        check_priority(Priority::First),
        ["--remote_execution_priority=2"]
    );
}

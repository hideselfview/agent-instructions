use super::*;
use crate::testing::{Scratch, git};

/// A repo with a BUILD file in each folder of <packages>.
fn workspace(name: &str, packages: &[&str]) -> (Scratch, PathBuf) {
    let scratch = Scratch::new(name);
    let top = scratch.dir.join("demo");
    for package in packages {
        std::fs::create_dir_all(top.join(package)).unwrap();
        std::fs::write(top.join(package).join("BUILD.bazel"), "").unwrap();
    }
    git(&top, &["init", "-q"]);
    (scratch, top)
}

fn run(dir: &Path, verb: Verb, args: &[&str], agent: bool) -> Result<()> {
    let args: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();
    require_part(dir, verb, &args, || {
        Ok(agent.then(|| Caller {
            session: "s".into(),
            id: "a".into(),
        }))
    })
}

/// One test for each word that covers every package of a repo of three.
macro_rules! refuses {
    ($($name:ident: $word:literal,)*) => {$(
        #[test]
        fn $name() {
            let (_scratch, top) = workspace(stringify!($name), &["", "crates/a", "crates/b"]);
            let said = run(&top, Verb::Build, &["--config=check", $word], true)
                .unwrap_err()
                .text();
            assert_eq!(
                said,
                format!(
                    "builds bazel refuses {}: it covers every package of the repo. Build and test only what you change, with named targets or --affected.",
                    $word
                )
            );
        }
    )*};
}

refuses! {
    refuses_every_package: "//...",
    refuses_every_package_s_rules: "//...:all",
    refuses_every_package_s_targets: "//...:*",
    refuses_every_package_s_all_targets: "//...:all-targets",
    refuses_the_repo_named_with_one_at: "@//...",
    refuses_the_repo_named_with_two_ats: "@@//...",
    refuses_the_dots_at_the_top: "...",
    refuses_the_dots_and_all_at_the_top: "...:all",
}

/// One test for each command that passes in a repo of three packages.
macro_rules! passes {
    ($($(#[$doc:meta])* $name:ident: $verb:ident in $folder:literal, [$($word:literal),*], agent $agent:literal,)*) => {$(
        $(#[$doc])*
        #[test]
        fn $name() {
            let (_scratch, top) = workspace(stringify!($name), &["", "crates/a", "crates/b"]);
            run(&top.join($folder), Verb::$verb, &[$($word),*], $agent).unwrap();
        }
    )*};
}

passes! {
    the_person_builds_the_whole_repo: Build in "", ["//..."], agent false,
    named_targets_pass: Test in "", ["//crates/a:a", "//:format"], agent true,
    affected_passes: Test in "", ["--affected"], agent true,
    a_prefix_of_some_packages_passes: Test in "", ["//crates/..."], agent true,
    one_package_s_targets_pass: Test in "", ["//crates/a:all"], agent true,
    /// `//:all` names the targets of the top package alone.
    the_top_package_s_targets_pass: Build in "", ["//:all"], agent true,
    another_repo_s_pattern_passes: Build in "", ["@other//..."], agent true,
    a_pattern_taken_out_passes: Build in "", ["//crates/a", "--", "-//..."], agent true,
    a_flag_s_value_passes: Test in "", ["--test_arg=..."], agent true,
    a_run_s_arguments_pass: Run in "", ["//:format", "--", "//..."], agent true,
    /// Relative to a folder, `...` names the packages under it.
    the_dots_under_a_folder_pass: Build in "crates", ["..."], agent true,
}

#[test]
fn a_target_after_the_separator_of_a_test_is_refused() {
    let (_scratch, top) = workspace("whole-repo-separator", &["", "crates/a"]);
    run(&top, Verb::Test, &["--", "//..."], true).unwrap_err();
}

#[test]
fn a_prefix_that_every_package_is_under_is_refused() {
    let (_scratch, top) = workspace("whole-repo-prefix", &["src/a", "src/b"]);
    run(&top, Verb::Build, &["//src/..."], true).unwrap_err();
}

#[test]
fn the_dots_in_a_folder_that_every_package_is_under_are_refused() {
    let (_scratch, top) = workspace("whole-repo-folder", &["src/a", "src/b"]);
    run(&top.join("src"), Verb::Build, &["..."], true).unwrap_err();
}

#[test]
fn an_ignored_folder_s_build_file_makes_no_package() {
    let (_scratch, top) = workspace("whole-repo-ignored", &["src/a", "vendor"]);
    std::fs::write(top.join(".bazelignore"), "vendor\n").unwrap();
    run(&top, Verb::Build, &["//src/..."], true).unwrap_err();
}

#[test]
fn the_top_package_s_targets_are_refused_when_no_other_package_exists() {
    let (_scratch, top) = workspace("whole-repo-one-package", &[""]);
    run(&top, Verb::Build, &["//:all"], true).unwrap_err();
}

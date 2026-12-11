use super::*;
use crate::testing::{Scratch, git};

fn words(args: &[&str]) -> Vec<String> {
    args.iter().map(|arg| arg.to_string()).collect()
}

/// One test for each flag that `require_cached` refuses.
macro_rules! refuses_flag {
    ($($name:ident: $flag:literal,)*) => {$(
        #[test]
        fn $name() {
            let said = require_cached(&words(&["//a:b", $flag])).unwrap_err().text();
            assert_eq!(said, format!("builds bazel refuses {}. {RULE}", $flag));
        }
    )*};
}

refuses_flag! {
    refuses_noremote_accept_cached: "--noremote_accept_cached",
    refuses_remote_accept_cached_false: "--remote_accept_cached=false",
    refuses_remote_accept_cached_0: "--remote_accept_cached=0",
    refuses_noremote_upload_local_results: "--noremote_upload_local_results",
    refuses_remote_upload_local_results_no: "--remote_upload_local_results=no",
    refuses_cache_test_results_no: "--cache_test_results=no",
    refuses_cache_test_results_in_capitals: "--cache_test_results=False",
    refuses_nocache_test_results: "--nocache_test_results",
    refuses_the_short_nocache_test_results: "-t-",
    refuses_the_short_cache_test_results_no: "-t=no",
    refuses_runs_per_test_with_a_count: "--runs_per_test=3",
    refuses_runs_per_test: "--runs_per_test",
    refuses_nocache: "--nocache",
}

/// One test for each list of words that `require_cached` passes.
macro_rules! passes {
    ($($(#[$doc:meta])* $name:ident: [$($word:literal),*],)*) => {$(
        $(#[$doc])*
        #[test]
        fn $name() {
            require_cached(&words(&[$($word),*])).unwrap();
        }
    )*};
}

passes! {
    an_ordinary_build_passes: ["//a:b"],
    an_ordinary_test_passes: ["//a:b_test", "--test_filter=opens", "--config=check"],
    flags_that_keep_the_cache_pass: [
        "--remote_accept_cached",
        "--cache_test_results=auto",
        "-t",
        "--remote_upload_local_results=true",
        "--runs_per_test_detects_flakes",
        "--test_arg=--nocache"
    ],
    /// The words after `--` are no flags of Bazel's.
    words_after_the_separator_pass: ["//a:app", "--", "--nocache", "--runs_per_test=3"],
}

/// One test for each verb that `Verb::of` refuses with the rule.
macro_rules! refuses_verb {
    ($($name:ident: $verb:literal,)*) => {$(
        #[test]
        fn $name() {
            let said = Verb::of($verb).unwrap_err().text();
            assert_eq!(said, format!("builds bazel refuses {}. {RULE}", $verb));
        }
    )*};
}

refuses_verb! {
    refuses_clean: "clean",
    refuses_expunge: "expunge",
}

/// An agent builds its checkout's branch, never a commit it detached HEAD at;
/// the person may, and so may a rebase in progress.
#[test]
fn an_agent_builds_no_detached_head() {
    let scratch = Scratch::new("measuring-detached");
    let top = scratch.dir.join("demo");
    std::fs::create_dir_all(&top).unwrap();
    git(&top, &["init", "-q"]);
    git(&top, &["commit", "-q", "--allow-empty", "-m", "one"]);
    let agent = || {
        Ok(Some(Caller {
            session: "s".into(),
            id: "a".into(),
        }))
    };
    require_own_commit(&top, || panic!("read the agent on a branch")).unwrap();
    git(&top, &["switch", "-q", "--detach"]);
    let said = require_own_commit(&top, agent).unwrap_err().text();
    assert!(
        said.starts_with("builds bazel refuses to build the detached HEAD of ")
            && said.ends_with(RULE),
        "{said}"
    );
    require_own_commit(&top, || Ok(None)).unwrap();
    std::fs::create_dir(top.join(".git/rebase-merge")).unwrap();
    require_own_commit(&top, agent).unwrap();
}

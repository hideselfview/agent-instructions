use super::*;
use crate::testing::{Scratch, git};

fn words(args: &[&str]) -> Vec<String> {
    args.iter().map(|arg| arg.to_string()).collect()
}

#[test]
fn each_flag_that_reruns_cached_work_is_refused_stating_the_rule() {
    for flag in [
        "--noremote_accept_cached",
        "--remote_accept_cached=false",
        "--remote_accept_cached=0",
        "--noremote_upload_local_results",
        "--remote_upload_local_results=no",
        "--cache_test_results=no",
        "--cache_test_results=False",
        "--nocache_test_results",
        "-t-",
        "-t=no",
        "--runs_per_test=3",
        "--runs_per_test",
        "--nocache",
    ] {
        let said = require_cached(&words(&["//a:b", flag])).unwrap_err().text();
        assert_eq!(said, format!("builds bazel refuses {flag}. {RULE}"));
    }
}

/// An ordinary build or test passes, with flags that keep the cache and with
/// the words after `--`, which are no flags of Bazel's.
#[test]
fn an_ordinary_build_and_test_pass() {
    for args in [
        &["//a:b"][..],
        &["//a:b_test", "--test_filter=opens", "--config=check"],
        &[
            "--remote_accept_cached",
            "--cache_test_results=auto",
            "-t",
            "--remote_upload_local_results=true",
            "--runs_per_test_detects_flakes",
            "--test_arg=--nocache",
        ],
        &["//a:app", "--", "--nocache", "--runs_per_test=3"],
    ] {
        require_cached(&words(args)).unwrap();
    }
}

#[test]
fn clean_and_expunge_are_refused_stating_the_rule() {
    for verb in ["clean", "expunge"] {
        let said = Verb::of(verb).unwrap_err().text();
        assert_eq!(said, format!("builds bazel refuses {verb}. {RULE}"));
    }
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

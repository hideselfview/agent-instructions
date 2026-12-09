use super::*;
use crate::testing::{Scratch, git_out};

/// A repo in the scratch folder with three commits, `a`, `b` and `c`, whose
/// origin/main is `c`; returns each commit's id.
fn repo(scratch: &Scratch) -> [String; 3] {
    let dir = scratch.repo_path("bae");
    std::fs::create_dir_all(&dir).unwrap();
    git_out(&dir, &["init", "-q", "-b", "main"]);
    git_out(&dir, &["config", "user.name", "t"]);
    git_out(&dir, &["config", "user.email", "t@t"]);
    git_out(&dir, &["config", "commit.gpgsign", "false"]);
    let ids = ["a", "b", "c"].map(|name| {
        std::fs::write(dir.join(name), name).unwrap();
        git_out(&dir, &["add", name]);
        git_out(&dir, &["commit", "-q", "-m", &format!("Add {name}")]);
        git_out(&dir, &["rev-parse", "HEAD"])
    });
    git_out(&dir, &["update-ref", "refs/remotes/origin/main", &ids[2]]);
    ids
}

/// The words an agent reads name the lane, the commit and what the step said.
#[test]
fn the_words_for_a_build_that_meets_a_broken_main_name_the_lane_and_the_error() {
    let scratch = Scratch::new("main-broken-words");
    let [_, b, _] = repo(&scratch);
    let failure = Failure {
        step: "build".into(),
        excerpt: Some("error: one\nerror: two".into()),
    };
    let words = broken_words(
        &scratch.places(),
        &scratch.repo_path("bae"),
        "bae",
        "ios",
        &b,
        &failure,
    )
    .unwrap();
    assert!(
        words.starts_with("origin/main is broken for ios in bae: it did not build at "),
        "{words}"
    );
    assert!(words.contains("\"Add b\""), "{words}");
    assert!(words.contains("error: one | error: two"), "{words}");
}

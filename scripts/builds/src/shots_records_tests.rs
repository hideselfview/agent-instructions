use super::*;
use crate::lists::fixtures::{NOON, make_store_named, stamp};
use crate::testing::Scratch;

const BUILT: &str = "0123456789012345678901234567890123456789";
const OTHER: &str = "abcdefabcdefabcdefabcdefabcdefabcdefabcd";

fn take(branch: &str, commit: &str, prefix: &str) -> Take {
    Take {
        branch: branch.to_string(),
        commit: commit.to_string(),
        prefix: prefix.to_string(),
        passed: true,
    }
}

/// The prefixes `takes` reads for the branch `work`, whose commits are
/// `BUILT`, since `NOON`, after recording <recorded>, each at its time.
fn read(tag: &str, recorded: &[(Take, i64)]) -> Vec<String> {
    let scratch = Scratch::new(tag);
    let places = scratch.places();
    let store = make_store_named(&places, "demo", &["bae"]);
    for (take, at) in recorded {
        let stamp = stamp(*at);
        store
            .write(&stamp, "shots take", |db| {
                record_take(db, "bae", take, &stamp)
            })
            .unwrap();
    }
    takes(&places, "bae", "work", &[BUILT.to_string()], NOON)
        .unwrap()
        .into_iter()
        .map(|take| take.prefix)
        .collect()
}

#[test]
fn a_branchs_takes_are_those_of_its_name_or_its_commits() {
    let found = read(
        "records-takes",
        &[
            (take("work", OTHER, "mac.named."), NOON),
            (take(BUILT, BUILT, "mac.by-commit."), NOON),
            (take("other", OTHER, "mac.other."), NOON),
        ],
    );
    assert_eq!(found, ["mac.named.", "mac.by-commit."]);
}

#[test]
fn a_take_before_the_branchs_first_commit_is_another_branchs() {
    let found = read(
        "records-takes-since",
        &[(take("work", BUILT, "mac.old."), NOON - 1)],
    );
    assert_eq!(found, Vec::<String>::new());
}

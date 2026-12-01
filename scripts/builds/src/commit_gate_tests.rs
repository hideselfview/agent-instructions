use super::*;
use crate::lane::Lane;
use crate::testing::Scratch;
use std::sync::mpsc::channel;
use std::time::Duration;

fn take_for(places: &Places, lane: Lane, commit: &str, what: &str) -> Gate {
    take(places, "demo", lane, commit, what, &|_| (), &|| false)
        .unwrap()
        .unwrap()
}

/// A second build of a commit in a lane waits while the first runs, names
/// the first, and goes on once the first ends.
#[test]
fn a_second_build_of_a_commit_in_a_lane_waits_for_the_first_and_names_it() {
    let scratch = Scratch::new("commit-gate-wait");
    let places = scratch.places();
    let first = take_for(&places, Lane::MAC, "abc123", "first's build of abc123");
    let (announced, waiting) = channel();
    let (taken, got) = channel();
    let second = {
        let places = places.clone();
        std::thread::spawn(move || {
            let gate = take(
                &places,
                "demo",
                Lane::MAC,
                "abc123",
                "second's build of abc123",
                &|words| announced.send(words.to_string()).unwrap(),
                &|| false,
            )
            .unwrap()
            .unwrap();
            taken.send(()).unwrap();
            gate
        })
    };
    let words = waiting.recv_timeout(Duration::from_secs(30)).unwrap();
    assert!(
        words.contains("first's build of abc123") && words.contains("mac"),
        "{words}"
    );
    assert!(
        got.try_recv().is_err(),
        "the second build ran beside the first"
    );
    drop(first);
    got.recv_timeout(Duration::from_secs(30)).unwrap();
    drop(second.join().unwrap());
}

/// Builds of other commits, other lanes and other repos wait for none.
#[test]
fn builds_of_another_commit_lane_or_repo_wait_for_no_one() {
    let scratch = Scratch::new("commit-gate-others");
    let places = scratch.places();
    let _first = take_for(&places, Lane::MAC, "abc123", "first");
    let _commit = take_for(&places, Lane::MAC, "def456", "other commit");
    let _lane = take_for(&places, Lane::ANDROID, "abc123", "other lane");
    let _repo = take(
        &places,
        "other",
        Lane::MAC,
        "abc123",
        "other repo",
        &|_| panic!("waited"),
        &|| false,
    )
    .unwrap()
    .unwrap();
}

/// A takeover ends the wait with no gate.
#[test]
fn a_takeover_ends_the_wait() {
    let scratch = Scratch::new("commit-gate-stopped");
    let places = scratch.places();
    let _first = take_for(&places, Lane::MAC, "abc123", "first");
    let second = take(
        &places,
        "demo",
        Lane::MAC,
        "abc123",
        "second",
        &|_| (),
        &|| true,
    )
    .unwrap();
    assert!(second.is_none());
}

/// Taking a gate deletes the files of commits no build has taken for a
/// week, and leaves the others.
#[test]
fn taking_a_gate_deletes_the_files_of_commits_untaken_for_a_week() {
    let scratch = Scratch::new("commit-gate-old");
    let places = scratch.places();
    let old = take_for(&places, Lane::MAC, "old111", "old");
    let recent = take_for(&places, Lane::MAC, "new222", "recent");
    let old_file = gate_file(&places, "demo", Lane::MAC, "old111");
    let recent_file = gate_file(&places, "demo", Lane::MAC, "new222");
    drop((old, recent));
    let week_ago = std::time::SystemTime::now() - Duration::from_secs(8 * 24 * 3600);
    std::fs::File::options()
        .write(true)
        .open(&old_file)
        .unwrap()
        .set_modified(week_ago)
        .unwrap();
    let _next = take_for(&places, Lane::MAC, "next33", "next");
    assert!(!old_file.exists());
    assert!(recent_file.exists());
}

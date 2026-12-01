use super::*;
use crate::lane::Lane;
use crate::testing::Scratch;
use std::sync::mpsc::channel;
use std::time::Duration;

fn take_for(places: &Places, lane: Lane, commit: &str, what: &str) -> Gate {
    take(places, "demo", lane, Of::Commit(commit), what, &|_| ()).unwrap()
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
                Of::Commit("abc123"),
                "second's build of abc123",
                &|words| announced.send(words.to_string()).unwrap(),
            )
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
        Of::Commit("abc123"),
        "other repo",
        &|_| panic!("waited"),
    )
    .unwrap();
}

/// Taking a gate deletes the files of commits no build has taken for a
/// week, and leaves the others.
#[test]
fn taking_a_gate_deletes_the_files_of_commits_untaken_for_a_week() {
    let scratch = Scratch::new("commit-gate-old");
    let places = scratch.places();
    let old = take_for(&places, Lane::MAC, "old111", "old");
    let recent = take_for(&places, Lane::MAC, "new222", "recent");
    let old_file = Of::Commit("old111").file(&places, "demo", Lane::MAC);
    let recent_file = Of::Commit("new222").file(&places, "demo", Lane::MAC);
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

/// A process the build leaves behind does not keep the gate: the next build
/// of the commit takes it as soon as the first build's gate drops.
#[test]
fn a_process_a_build_leaves_behind_does_not_keep_its_gate() {
    let scratch = Scratch::new("commit-gate-leftover");
    let places = scratch.places();
    let first = take_for(&places, Lane::MAC, "abc123", "first");
    let mut leftover = std::process::Command::new("sleep")
        .arg("60")
        .spawn()
        .unwrap();
    drop(first);
    let second = take(
        &places,
        "demo",
        Lane::MAC,
        Of::Commit("abc123"),
        "second",
        &|_| panic!("waited for a process the build left behind"),
    );
    leftover.kill().unwrap();
    leftover.wait().unwrap();
    drop(second.unwrap());
}

fn take_branch(places: &Places, repo: &str, lane: Lane, branch: &str, what: &str) -> Gate {
    take(places, repo, lane, Of::Branch(branch), what, &|_| ()).unwrap()
}

/// A second build of a branch waits while another build of the branch runs
/// in the lane, whatever commit each builds, and names the first.
#[test]
fn a_second_build_of_a_branch_waits_for_the_first_whatever_the_commit() {
    let scratch = Scratch::new("commit-gate-branch");
    let places = scratch.places();
    let first = take_branch(&places, "demo", Lane::MAC, "artwork/set", "first's build");
    let (announced, waiting) = channel();
    let second = {
        let places = places.clone();
        std::thread::spawn(move || {
            take(
                &places,
                "demo",
                Lane::MAC,
                Of::Branch("artwork/set"),
                "second's build",
                &|words| announced.send(words.to_string()).unwrap(),
            )
            .unwrap()
        })
    };
    let words = waiting.recv_timeout(Duration::from_secs(30)).unwrap();
    assert!(
        words.contains("first's build") && words.contains("artwork/set") && words.contains("mac"),
        "{words}"
    );
    drop(first);
    drop(second.join().unwrap());
}

/// Builds of another branch, lane or repo wait for no one, and a branch
/// named like another's file does not share its gate.
#[test]
fn builds_of_another_branch_lane_or_repo_wait_for_no_branch_build() {
    let scratch = Scratch::new("commit-gate-branches");
    let places = scratch.places();
    let _first = take_branch(&places, "demo", Lane::MAC, "a/b", "first");
    let _branch = take_branch(&places, "demo", Lane::MAC, "a-b", "other branch");
    let _lane = take_branch(&places, "demo", Lane::ANDROID, "a/b", "other lane");
    let _repo = take_branch(&places, "other", Lane::MAC, "a/b", "other repo");
}

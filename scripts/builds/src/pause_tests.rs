use super::*;
use crate::testing::Scratch;

#[test]
fn pausing_twice_leaves_one_record_with_the_first_beginning_and_the_new_why() {
    let scratch = Scratch::new("pause-twice");
    let places = scratch.places();
    assert_eq!(read(&places).unwrap(), None);
    set(&places, "grid-coordinator", "fix builds", 1_000).unwrap();
    let second = set(&places, "someone", "still fixing builds", 2_000).unwrap();
    assert_eq!(
        (second.since, second.by.as_str(), second.why.as_str()),
        (1_000, "someone", "still fixing builds")
    );
    assert_eq!(read(&places).unwrap(), Some(second));
    let files = std::fs::read_dir(crate::reservations::dir_of(&places))
        .unwrap()
        .filter(|entry| entry.as_ref().unwrap().file_name() == "paused")
        .count();
    assert_eq!(files, 1);
}

#[test]
fn resuming_twice_changes_nothing_the_second_time_and_fails_with_no_error() {
    let scratch = Scratch::new("resume-twice");
    let places = scratch.places();
    assert!(!clear(&places).unwrap(), "no pause to end");
    set(&places, "me", "why", 1_000).unwrap();
    assert!(clear(&places).unwrap());
    assert!(!clear(&places).unwrap());
    assert_eq!(read(&places).unwrap(), None);
}

#[test]
fn the_line_names_who_paused_builds_since_when_and_why() {
    let pause = Pause {
        by: "grid-coordinator".to_string(),
        since: 1_800_000_000,
        why: "fixing the ledger".to_string(),
    };
    let line = pause.line();
    assert!(
        line.starts_with("builds is paused by grid-coordinator since 20")
            && line.ends_with(": fixing the ledger"),
        "{line}"
    );
}

#[test]
fn a_command_that_starts_an_agent_is_refused_while_builds_is_paused_and_runs_after() {
    let scratch = Scratch::new("pause-refuses");
    let places = scratch.places();
    refuse_while_paused(&places, "builds agent run").unwrap();
    set(&places, "grid-coordinator", "fix builds", 1_000).unwrap();
    let said = refuse_while_paused(&places, "builds agent run")
        .unwrap_err()
        .text();
    assert!(
        said.contains("builds agent run starts no work: builds is paused by grid-coordinator")
            && said.contains("fix builds"),
        "{said}"
    );
    clear(&places).unwrap();
    refuse_while_paused(&places, "builds agent run").unwrap();
}

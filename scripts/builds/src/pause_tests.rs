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
    assert!(places.pause_file().is_file());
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
        why: "fixing the store".to_string(),
    };
    let line = pause.line();
    assert!(
        line.starts_with("builds is paused by grid-coordinator since 20")
            && line.ends_with(": fixing the store"),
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

/// A fake waiter whose pause file never changes: each wait lasts its whole
/// time.
struct Fake(Duration);

impl Waiter for Fake {
    fn now(&mut self) -> Duration {
        self.0
    }

    fn until_changed(&mut self, at_most: Duration) -> Result<()> {
        self.0 += at_most;
        Ok(())
    }
}

/// A paused wait says so when it starts and once a minute after, waits
/// through a pause it cannot read, and ends when the pause does, however long
/// that takes.
#[test]
fn a_paused_wait_says_so_each_minute_until_the_pause_ends() {
    let pause = Pause {
        by: "coordinator".to_string(),
        since: 0,
        why: "test".to_string(),
    };
    let mut look = 0;
    let mut read = || {
        look += 1;
        match look {
            3 => Err(crate::fail::Fail::Message(
                "the pause file holds junk".to_string(),
            )),
            n if n <= 10 => Ok(Some(pause.clone())),
            _ => Ok(None),
        }
    };
    let mut waiter = Fake(Duration::ZERO);
    let mut said = Vec::new();
    wait_while_paused(&mut read, &mut waiter, &mut |line| said.push(line)).unwrap();
    assert_eq!(waiter.0, PAUSE_SAY * 10);
    assert_eq!(said.len(), 10, "{said:#?}");
    assert!(
        said[0].starts_with("builds is paused by coordinator since ")
            && said[0].ends_with(": test; this build starts when it ends"),
        "{}",
        said[0]
    );
}

#[test]
fn a_wait_while_builds_runs_waits_for_nothing() {
    let mut waiter = Fake(Duration::ZERO);
    let mut said = Vec::new();
    wait_while_paused(&mut || Ok(None), &mut waiter, &mut |line| said.push(line)).unwrap();
    assert_eq!((waiter.0, said.len()), (Duration::ZERO, 0));
}

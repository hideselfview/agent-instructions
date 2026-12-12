use super::*;
use crate::cloud_worker::state::{BoxLine, Live, Report};

fn state(states: Vec<BoxState>) -> State {
    State {
        boxes: states
            .into_iter()
            .enumerate()
            .map(|(at, state)| BoxLine {
                report: Report {
                    number: at + 1,
                    state,
                },
                changed: 0,
            })
            .collect(),
        ..State::default()
    }
}

fn running() -> BoxState {
    BoxState::Running(Live {
        kind: "c7a.16xlarge".to_string(),
        instance: "i-1".to_string(),
    })
}

fn load(swapped_pages: u64) -> BoxLoad {
    BoxLoad {
        cores: 64,
        load: [47.2, 52.4, 47.9],
        cpu_percent: 97,
        memory_total_bytes: 128 << 30,
        memory_used_bytes: 71 << 30,
        swapped_pages,
        free_kib: 212 << 20,
    }
}

fn read(state: Option<State>, loads: Vec<(usize, Result<BoxLoad, String>)>) -> Reading {
    Reading {
        state,
        loads: loads.into_iter().collect(),
    }
}

fn words(rows: &[BoxRow]) -> Vec<(&str, &str)> {
    rows.iter()
        .map(|row| match &row.shows {
            BoxShows::State(words) => (row.name.as_str(), words.as_str()),
            BoxShows::Running { .. } => (row.name.as_str(), "running"),
        })
        .collect()
}

#[test]
fn a_box_that_does_not_run_shows_its_state() {
    let why = BoxState::Unavailable {
        why: "no spot room".to_string(),
    };
    let rows = Boxes::default().rows(
        Ok(read(Some(state(vec![BoxState::Off, why])), vec![])),
        1000,
        None,
    );
    assert_eq!(
        words(&rows),
        [
            ("cloud-1", "off"),
            ("cloud-2", "unavailable (no spot room)")
        ]
    );
}

#[test]
fn one_row_says_why_builds_knows_no_box() {
    let mut boxes = Boxes::default();
    let missing = boxes.rows(Ok(read(None, vec![])), 1000, None);
    assert_eq!(words(&missing), [("cloud", "unavailable (not set up)")]);
    let no_key = State {
        unavailable: Some("no key".to_string()),
        ..State::default()
    };
    let rows = boxes.rows(Ok(read(Some(no_key), vec![])), 1000, None);
    assert_eq!(words(&rows), [("cloud", "unavailable (no key)")]);
    let rows = boxes.rows(Err("m1 did not answer".to_string()), 1000, None);
    assert_eq!(
        words(&rows),
        [("cloud", "state unknown: m1 did not answer")]
    );
}

#[test]
fn a_running_box_keeps_ten_minutes_of_its_samples() {
    let mut boxes = Boxes::default();
    let slots = Slots {
        running: 48,
        total: 60,
    };
    let slots = BTreeMap::from([("cloud-1".to_string(), slots)]);
    let at = |boxes: &mut Boxes, now, loaded| {
        let reading = read(Some(state(vec![running()])), vec![(1, loaded)]);
        match boxes.rows(Ok(reading), now, Some(&slots)).remove(0).shows {
            BoxShows::Running { read, history } => (read, history),
            BoxShows::State(words) => panic!("the box shows {words}"),
        }
    };
    at(&mut boxes, 1000, Ok(load(0)));
    let (read, history) = at(&mut boxes, 1010, Ok(load(50)));
    let BoxRead::Figures(figures) = read else {
        panic!("no figures: {read:?}");
    };
    assert_eq!(figures.swapping_per_second, Some(5.0));
    assert_eq!(history.len(), 2);
    assert_eq!(history[1].busy, Some(48));
    // A failed reading keeps what was read, and drops what is too old.
    let (read, history) = at(&mut boxes, 1605, Err("no tunnel".to_string()));
    assert_eq!(read, BoxRead::Failed("no tunnel".to_string()));
    assert_eq!(history.iter().map(|s| s.at).collect::<Vec<_>>(), [1010]);
}

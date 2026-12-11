use super::*;
use crate::testing::Scratch;

const NOW: i64 = 1_800_000_000;

fn after(before: Option<&State>, now: i64, month: &str, boxes: &[Report]) -> State {
    State::after(
        before,
        Seen {
            now,
            month,
            unavailable: None,
            boxes,
            spot_price: None,
        },
    )
}

fn running(number: usize) -> Report {
    Report {
        number,
        state: BoxState::Running(Live {
            kind: "c8g.24xlarge".to_string(),
            instance: "i-1".to_string(),
        }),
    }
}

fn off(number: usize) -> Report {
    Report {
        number,
        state: BoxState::Off,
    }
}

#[test]
fn an_instance_adds_the_time_between_two_looks_to_the_months_hours() {
    let first = after(None, NOW, "2027-01", &[running(1)]);
    assert_eq!(first.hours, 0.0);
    let second = after(Some(&first), NOW + 1800, "2027-01", &[running(1)]);
    assert_eq!(second.hours, 0.5);
    let next_month = after(Some(&second), NOW + 3600, "2027-02", &[running(1)]);
    assert_eq!(next_month.hours, 0.5);
    let stopped = after(Some(&next_month), NOW + 7200, "2027-02", &[off(1)]);
    assert_eq!(stopped.hours, 0.5);
}

#[test]
fn a_box_keeps_the_time_of_its_last_change() {
    let first = after(None, NOW, "2027-01", &[off(1)]);
    let second = after(Some(&first), NOW + 5, "2027-01", &[off(1)]);
    assert_eq!(second.boxes[0].changed, NOW);
    let third = after(Some(&second), NOW + 10, "2027-01", &[running(1)]);
    assert_eq!(third.boxes[0].changed, NOW + 10);
}

fn running_box_and_one_with_no_setup() -> State {
    let no_setup = Report {
        number: 2,
        state: BoxState::Unavailable {
            why: "no setup".to_string(),
        },
    };
    after(None, NOW, "2027-01", &[running(1), no_setup])
}

#[test]
fn host_list_says_each_boxs_state_type_and_slots() {
    let worker = Worker {
        id: "cloud-1-00000000-0000-0000-0000-000000000000".to_string(),
        running_actions: 12,
        max_inflight_tasks: 92,
        is_draining: false,
        platform_properties: Default::default(),
        available_platform_properties: Default::default(),
    };
    assert_eq!(
        running_box_and_one_with_no_setup().lines(Some(&[worker])),
        [
            "cloud-1: running, c8g.24xlarge, 12 of 92 slots running",
            "cloud-2: unavailable (no setup)",
        ]
    );
}

#[test]
fn host_list_says_the_slots_are_unknown_when_the_scheduler_does_not_answer() {
    assert_eq!(
        running_box_and_one_with_no_setup().lines(None)[0],
        "cloud-1: running, c8g.24xlarge, slots unknown"
    );
}

#[test]
fn a_look_that_fails_keeps_the_boxes_and_says_why() {
    let scratch = Scratch::new("cloud-state");
    let file = scratch.dir.join("cloud-worker.json");
    let before = running_box_and_one_with_no_setup();
    before.write(&file).unwrap();
    let after = State::after_failure(&file, "no scheduler".to_string()).unwrap();
    assert_eq!(after.boxes, before.boxes);
    assert_eq!(
        after.lines(None)[0],
        "cloud boxes: the job's last look failed: no scheduler"
    );
}

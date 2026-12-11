use super::*;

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
    Report::live(number, BoxState::Running, "c8g.24xlarge", "i-1")
}

#[test]
fn an_instance_adds_the_time_between_two_looks_to_the_months_hours() {
    let first = after(None, NOW, "2027-01", &[running(1)]);
    assert_eq!(first.hours, 0.0);
    let second = after(Some(&first), NOW + 1800, "2027-01", &[running(1)]);
    assert_eq!(second.hours, 0.5);
    let next_month = after(Some(&second), NOW + 3600, "2027-02", &[running(1)]);
    assert_eq!(next_month.hours, 0.5);
    let off = Report::idle(1, BoxState::Off);
    let stopped = after(Some(&next_month), NOW + 7200, "2027-02", &[off]);
    assert_eq!(stopped.hours, 0.5);
}

#[test]
fn a_box_keeps_the_time_of_its_last_change() {
    let off = Report::idle(1, BoxState::Off);
    let first = after(None, NOW, "2027-01", std::slice::from_ref(&off));
    let second = after(Some(&first), NOW + 5, "2027-01", &[off]);
    assert_eq!(second.boxes[0].changed, NOW);
    let third = after(Some(&second), NOW + 10, "2027-01", &[running(1)]);
    assert_eq!(third.boxes[0].changed, NOW + 10);
}

#[test]
fn host_list_says_each_boxs_state_type_and_slots() {
    let state = after(
        None,
        NOW,
        "2027-01",
        &[running(1), Report::unavailable(2, "no setup")],
    );
    let worker = Worker {
        id: "cloud-1-00000000-0000-0000-0000-000000000000".to_string(),
        running_actions: 12,
        max_inflight_tasks: 92,
        is_draining: false,
        platform_properties: Default::default(),
        available_platform_properties: Default::default(),
    };
    assert_eq!(
        state.lines(&[worker]),
        [
            "cloud-1: running, c8g.24xlarge, 12 of 92 slots running",
            "cloud-2: unavailable (no setup)",
        ]
    );
}

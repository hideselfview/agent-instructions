use super::*;

const NOW: i64 = 1_800_000_000;
const HOUR: i64 = 3600;

/// Ten days of history, and a day that began three hours ago.
fn clock() -> Clock {
    Clock {
        now: NOW,
        midnight: NOW - 3 * HOUR,
        history_from: NOW - 10 * DAY,
    }
}

/// <per_hour> events in the hour that ends <back> days before now, for each
/// of <days> days.
fn each_day(per_hour: i64, days: i64) -> Vec<i64> {
    (1..=days)
        .flat_map(|back| (0..per_hour).map(move |at| NOW - back * DAY - at * 60 - 30))
        .collect()
}

#[test]
fn a_count_per_hour_and_today_is_set_against_the_same_hours_of_earlier_days() {
    let mut events = each_day(5, 9);
    // This hour: three events. Today (three hours): the three and one more.
    events.extend([NOW - 60, NOW - 120, NOW - 180, NOW - 2 * HOUR]);
    let measure = count_measure("items landed", &events, clock());
    assert_eq!(
        measure.text,
        "items landed: 3 this hour (usual 5), 4 today (usual 5)"
    );
    assert!(!measure.far, "three against five is not far under");
}

#[test]
fn a_count_far_under_its_usual_is_marked() {
    let mut events = each_day(8, 9);
    events.push(NOW - 60);
    let measure = count_measure("items landed", &events, clock());
    assert!(
        measure
            .text
            .starts_with("items landed: 1 this hour (usual 8)")
    );
    assert!(measure.far);
}

#[test]
fn a_rate_with_no_history_has_no_usual_and_no_mark() {
    let measure = count_measure("items landed", &[NOW - 60], clock());
    assert_eq!(
        measure.text,
        "items landed: 1 this hour (usual 0), 1 today (usual 0)"
    );
    let young = Clock {
        history_from: NOW - HOUR,
        ..clock()
    };
    let measure = count_measure("items landed", &[NOW - 60], young);
    assert_eq!(
        measure.text,
        "items landed: 1 this hour (usual none recorded yet), 1 today (usual none recorded yet)"
    );
    assert!(!measure.far);
}

#[test]
fn a_median_time_far_over_the_usual_is_marked() {
    let mut rows: Vec<(i64, i64)> = each_day(3, 9).into_iter().map(|at| (at, 120)).collect();
    rows.extend([(NOW - 60, 40 * 60), (NOW - 300, 50 * 60)]);
    let measure = time_measure("app build queue wait", &rows, clock());
    assert_eq!(
        measure.text,
        "app build queue wait: 45m this hour (usual 2m), 45m today (usual 2m)"
    );
    assert!(measure.far);
}

#[test]
fn a_share_far_over_the_usual_is_marked_only_when_a_high_share_is_bad() {
    let mut rows: Vec<(i64, bool)> = each_day(5, 9)
        .into_iter()
        .enumerate()
        .map(|(at, when)| (when, at % 10 == 0))
        .collect();
    rows.extend((0..5).map(|at| (NOW - 60 * (at + 1), at < 4)));
    let marked = share_measure("test runs that failed", &rows, clock(), true);
    assert!(
        marked
            .text
            .starts_with("test runs that failed: 80% of 5 this hour (usual")
    );
    assert!(marked.far, "{marked:?}");
    assert!(!share_measure("findings confirmed", &rows, clock(), false).far);
}

#[test]
fn a_share_of_few_runs_is_too_noisy_to_mark() {
    let rows = vec![(NOW - 60, true), (NOW - 120, true)];
    assert!(!share_measure("app builds that failed", &rows, clock(), true).far);
}

#[test]
fn a_cards_in_flight_time_is_shared_out_by_state_and_a_state_that_grew_is_marked() {
    let day_start = |back: i64| NOW - 3 * HOUR - back * DAY;
    let stretch = |state: &str, start, end| Stretch {
        worktree: "/d/bae-worktrees/side-1".to_string(),
        state: state.to_string(),
        start,
        end,
    };
    let mut stretches: Vec<Stretch> = (1..=5)
        .flat_map(|back| {
            let start = day_start(back);
            [
                stretch("working", start, start + 2 * HOUR),
                stretch("needs-review", start + 2 * HOUR, start + 3 * HOUR),
            ]
        })
        .collect();
    // Today the card waits two of the three hours; a free card is no work.
    stretches.push(stretch("working", day_start(0), day_start(0) + HOUR));
    stretches.push(stretch("needs-review", day_start(0) + HOUR, NOW));
    stretches.push(stretch("free", day_start(0), NOW));
    let measure = state_measure(&stretches, clock());
    assert_eq!(
        measure.text,
        "in-flight time by state today: needs review 66% (usual 33%), working 33% (usual 66%)"
    );
    assert!(measure.far);
}

#[test]
fn the_usual_stretch_of_a_state_is_the_median_length_of_its_ended_stretches() {
    let stretch = |state: &str, start, end| Stretch {
        worktree: "/d/bae-worktrees/side-1".to_string(),
        state: state.to_string(),
        start,
        end,
    };
    let stretches = vec![
        stretch("needs-review", 0, 600),
        stretch("needs-review", 1000, 1200),
        stretch("needs-review", 2000, 3000),
        stretch("working", 0, 60),
        // The card is in this state still: its stretch has not ended.
        stretch("working", 4000, 5000),
    ];
    let usual = usual_stretch(&stretches, 5000);
    assert_eq!(usual["needs-review"], 600);
    assert_eq!(usual["working"], 60);
}

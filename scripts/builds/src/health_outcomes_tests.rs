use super::*;

const NOW: i64 = 1_800_000_000;
const HOUR: i64 = 3600;

fn flow(landed: &[(i64, i64)]) -> Flow {
    Flow {
        landed: landed.to_vec(),
        commits: vec![2, 3, 3, 4],
    }
}

#[test]
fn the_median_of_nothing_is_none_and_of_an_even_count_is_the_middle() {
    assert_eq!(median(&[]), None);
    assert_eq!(median(&[5, 1, 3]), Some(3));
    assert_eq!(median(&[4, 2]), Some(3));
}

#[test]
fn a_time_is_far_only_when_it_is_twice_the_usual_and_five_minutes_over() {
    assert!(far_time(65 * 60, Some(2 * 60)));
    assert!(!far_time(3 * 60, Some(60)), "under five minutes over");
    assert!(!far_time(100 * 60, Some(60 * 60)), "under twice the usual");
    assert!(!far_time(HOUR, None), "no usual to compare with");
}

#[test]
fn a_count_is_far_only_when_it_is_twice_the_usual_and_three_over() {
    assert!(far_count(13, Some(1)));
    assert!(!far_count(2, Some(1)));
    assert!(!far_count(13, None));
}

#[test]
fn start_to_landing_compares_the_last_day_with_the_days_before() {
    let slow = flow(&[
        (NOW - HOUR, 5 * HOUR),
        (NOW - 2 * DAY, HOUR),
        (NOW - 3 * DAY, HOUR),
        (NOW - 4 * DAY, 2 * HOUR),
    ]);
    let measures = flow_measures(&slow, NOW);
    assert_eq!(
        measures[0].text,
        "start to landing: 5h00m for the 1 landed in the last day; usual 1h00m"
    );
    assert!(measures[0].far);
    let ordinary = flow(&[(NOW - HOUR, HOUR), (NOW - 2 * DAY, HOUR)]);
    assert!(!flow_measures(&ordinary, NOW)[0].far);
}

#[test]
fn start_to_landing_says_when_nothing_landed_today() {
    let measures = flow_measures(&flow(&[(NOW - 2 * DAY, HOUR)]), NOW);
    assert_eq!(
        measures[0].text,
        "start to landing: nothing landed in the last day; usual 1h00m"
    );
    assert!(!measures[0].far);
}

#[test]
fn landings_per_day_show_the_trend_and_mark_a_day_far_below_usual() {
    // Two a day for the 13 days before, none today.
    let landed: Vec<_> = (1..14)
        .flat_map(|day| [(NOW - day * DAY - 60, HOUR), (NOW - day * DAY - 120, HOUR)])
        .collect();
    let measures = flow_measures(&flow(&landed), NOW);
    let per_day = &measures[1];
    assert_eq!(
        per_day.text,
        "landed per day: 0 in the last day; usual 2.0; trend 1.7 a day in the last 7 days, 2.0 in the 7 before"
    );
    assert!(per_day.far);
}

fn flying(waiting: i64, moved_at: i64) -> Vec<InFlight> {
    vec![InFlight {
        id: "#7".to_string(),
        title: "Fix it".to_string(),
        first: NOW - 6 * HOUR,
        worktrees: vec![Worktree {
            label: "bae/side-3".to_string(),
            held: None,
            moved_at,
            commits: Ok(Commits {
                last: Some(NOW - 3 * HOUR),
                waiting,
            }),
        }],
    }]
}

#[test]
fn an_item_in_flight_is_one_line_that_names_what_is_far_from_usual() {
    let usual = flow(&[(NOW - DAY, HOUR), (NOW - 2 * DAY, HOUR)]);
    let measures = in_flight_measures(&flying(13, NOW - 3 * HOUR), &usual, Some(12 * 60), NOW);
    let texts: Vec<_> = measures.iter().map(|m| (m.text.as_str(), m.far)).collect();
    assert_eq!(
        texts,
        [(
            "in flight: bae/side-3 (#7 \"Fix it\"): 6h00m old; usual start to landing 1h00m; no write for 3h00m; usual gap 12m; no commit for 3h00m; usual gap 12m; 13 commits waiting to land; usual 3 for a branch that lands",
            true
        )]
    );
}

#[test]
fn a_worktree_that_wrote_lately_with_few_commits_is_not_marked() {
    let usual = flow(&[(NOW - DAY, 6 * HOUR)]);
    let measures = in_flight_measures(&flying(3, NOW - 60), &usual, Some(12 * 60), NOW);
    // Only the commit gap is far, so only it is named.
    assert!(measures[0].far, "{measures:?}");
    assert!(
        !measures[0].text.contains("no write") && !measures[0].text.contains("waiting"),
        "{measures:?}"
    );
}

/// `flying` with its worktree held, and both its last write and its last
/// commit three hours old.
fn held() -> Vec<InFlight> {
    let mut flying = flying(3, NOW - 3 * HOUR);
    flying[0].worktrees[0].held = Some("waits on #8".to_string());
    flying
}

#[test]
fn a_held_worktree_gives_no_write_or_commit_reading() {
    let usual = flow(&[(NOW - DAY, 6 * HOUR)]);
    let measures = in_flight_measures(&held(), &usual, Some(12 * 60), NOW);
    assert!(!measures[0].far, "{measures:?}");
    assert!(
        !measures[0].text.contains("no write") && !measures[0].text.contains("no commit"),
        "{measures:?}"
    );
}

#[test]
fn an_old_item_in_a_held_worktree_is_marked_by_its_age_and_says_why_it_is_held() {
    let usual = flow(&[(NOW - DAY, HOUR)]);
    let measures = in_flight_measures(&held(), &usual, Some(12 * 60), NOW);
    assert_eq!(
        measures[0].text,
        "in flight: bae/side-3 [held: waits on #8] (#7 \"Fix it\"): 6h00m old; usual start to landing 1h00m"
    );
    assert!(measures[0].far);
}

#[test]
fn a_worktree_whose_git_cannot_be_read_is_marked_with_the_reason() {
    let mut flying = flying(0, NOW - 60);
    flying[0].worktrees[0].commits = Err("not a git repository".to_string());
    let measures = in_flight_measures(&flying, &flow(&[(NOW - DAY, 7 * HOUR)]), None, NOW);
    assert_eq!(
        measures[0].text,
        "in flight: bae/side-3 (#7 \"Fix it\"): git could not be read: not a git repository"
    );
    assert!(measures[0].far);
}

#[test]
fn items_that_share_a_worktree_are_one_line_naming_the_worktree_and_its_items() {
    let mut five = Vec::new();
    for id in 1..=5 {
        let mut item = flying(69, NOW - 60).remove(0);
        item.id = format!("#{id}");
        five.push(item);
    }
    let measures = in_flight_measures(&five, &flow(&[]), None, NOW);
    assert_eq!(measures.len(), 1);
    assert!(
        measures[0]
            .text
            .starts_with("in flight: bae/side-3 (#1, #2, #3, #4, #5): "),
        "{}",
        measures[0].text
    );
}

#[test]
fn the_usual_depth_wait_and_build_time_come_from_the_lanes_runs() {
    let run = |started_at, waited, ran| BuildRun {
        started_at,
        waited,
        ran,
    };
    // The second and third runs join while the first still waits.
    let runs = [run(0, 600, 120), run(100, 0, 100), run(200, 0, 140)];
    let usual = Usual::of(&runs);
    assert_eq!(usual.depth, Some(1));
    assert_eq!(usual.wait, Some(0));
    assert_eq!(usual.build, Some(120));
}

#[test]
fn a_lane_with_a_long_queue_and_a_long_wait_is_marked_against_its_usual() {
    let lane = Lane {
        name: "bae mac".to_string(),
        waiting: vec![65 * 60, 10 * 60, 5 * 60],
        running: vec![Running {
            build: "m1:side-1 pid 7".to_string(),
            seconds: 40 * 60,
        }],
        usual: Usual {
            depth: Some(0),
            wait: Some(60),
            build: Some(2 * 60),
        },
    };
    let measures = lane_measures(&[lane]);
    let texts: Vec<_> = measures.iter().map(|m| (m.text.as_str(), m.far)).collect();
    assert_eq!(
        texts,
        [
            ("bae mac: 3 builds waiting; usual 0", true),
            (
                "    bae mac: oldest build has waited 1h05m; usual wait 1m, usual build 2m",
                true
            ),
            ("    bae mac: a build has run 40m; usual build 2m", true),
        ]
    );
}

#[test]
fn an_idle_lane_is_left_out() {
    let lane = Lane {
        name: "bae mac".to_string(),
        waiting: vec![],
        running: vec![],
        usual: Usual::default(),
    };
    assert!(lane_measures(&[lane]).is_empty());
}

#[test]
fn the_usual_gap_counts_the_gaps_inside_stretches_of_work_only() {
    let runs: Vec<(String, i64)> = [0, 600, 1200, 1200 + 10 * HOUR]
        .into_iter()
        .map(|at| ("side-1".to_string(), at))
        .collect();
    assert_eq!(usual_gap(&runs), Some(600));
    assert_eq!(usual_gap(&[]), None);
}

#[test]
fn the_judges_waits_are_marked_when_the_oldest_is_far_over_the_usual_turnaround() {
    let measures = review_measures(&[NOW - 3 * HOUR, NOW - 60], &[], Some(10 * 60), NOW);
    assert_eq!(
        measures[0].text,
        "reviews: 2 findings wait for the judge, the oldest for 3h00m; usual review turnaround 10m"
    );
    assert!(measures[0].far);
    assert_eq!(measures[1].text, "reviews: no disputes wait for an answer");
    assert!(!measures[1].far);
    assert!(!review_measures(&[NOW - 60], &[], Some(10 * 60), NOW)[0].far);
}

#[test]
fn the_stack_shows_the_oldest_question_against_the_usual_answer_time() {
    let late = stack_measure(&[NOW - 2 * DAY, NOW - HOUR], Some(HOUR), NOW);
    assert_eq!(
        late.text,
        "the stack: 2 questions wait on you, the oldest for 2d0h; usual answer time 1h00m"
    );
    assert!(late.far);
    assert_eq!(
        stack_measure(&[], None, NOW).text,
        "the stack: no question waits on you"
    );
}

#[test]
fn a_host_under_memory_pressure_is_marked() {
    let measures = memory_measures(&[
        ("m1".to_string(), "normal".to_string()),
        ("m2".to_string(), "warning".to_string()),
    ]);
    assert_eq!(measures[0].text, "m1: memory pressure normal; usual normal");
    assert!(!measures[0].far);
    assert!(measures[1].far);
}

/// A far line whose minutes and counts move keeps its identity, and one whose
/// far readings change gets another.
#[test]
fn a_far_line_keeps_its_identity_while_only_its_numbers_move() {
    let flow = Flow {
        landed: vec![(NOW - 60, 60 * 60)],
        commits: vec![2],
    };
    let measure = |age: i64, quiet: i64| {
        let item = InFlight {
            id: "#4".to_string(),
            title: "Compose".to_string(),
            first: NOW - age,
            worktrees: vec![Worktree {
                label: "bae/side-1".to_string(),
                held: None,
                moved_at: NOW - quiet,
                commits: Ok(Commits {
                    last: None,
                    waiting: 1,
                }),
            }],
        };
        in_flight_measures(&[item], &flow, Some(10 * 60), NOW).remove(0)
    };
    let first = measure(3 * 3600, 60);
    let later = measure(4 * 3600, 120);
    let quiet = measure(4 * 3600, 3600);
    assert!(first.far && later.far && quiet.far);
    assert_ne!(first.text, later.text);
    assert_eq!(first.identity, later.identity);
    assert_ne!(first.identity, quiet.identity);
}

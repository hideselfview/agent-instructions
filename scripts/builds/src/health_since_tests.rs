use super::*;

const NOW: i64 = 1_800_000_000;
const FROM: i64 = NOW - 600;

fn texts(happened: &Happened) -> Vec<String> {
    since_measures(happened, FROM, NOW)
        .into_iter()
        .map(|measure| measure.text)
        .collect()
}

#[test]
fn a_quiet_window_says_each_thing_did_not_happen() {
    assert_eq!(
        texts(&Happened::default()),
        [
            "window: the last 10m",
            "items landed: none",
            "landings failed: none",
            "reviews: 0 run, 0 findings raised, 0 confirmed, 0 dropped",
            "app builds: 0 finished, 0 failed",
            "test runs: 0 finished, 0 failed",
            "agents: 0 started, 0 ended",
            "items: 0 added, 0 stopped",
        ]
    );
}

#[test]
fn each_failure_names_where_it_stopped_and_what_it_printed() {
    let happened = Happened {
        landed: vec!["#7".into(), "#9".into()],
        landings: vec![
            Landing {
                started_at: FROM + 1,
                branch: Some("work".into()),
                landed: true,
                last_step: Some("finish".into()),
            },
            Landing {
                started_at: FROM + 2,
                branch: Some("fix".into()),
                landed: false,
                last_step: Some("checks".into()),
            },
        ],
        review_runs: 2,
        findings: vec![
            FindingRow {
                raised_at: FROM + 5,
                settled: Some("confirmed".into()),
                settled_at: Some(FROM + 8),
            },
            FindingRow {
                raised_at: FROM + 5,
                settled: Some("dropped".into()),
                settled_at: Some(FROM + 9),
            },
            // Raised before the window, settled inside it.
            FindingRow {
                raised_at: FROM - 500,
                settled: Some("confirmed".into()),
                settled_at: Some(FROM + 3),
            },
        ],
        app_builds: vec![RunRow {
            started_at: FROM + 4,
            repo: "bae".into(),
            lane: "mac".into(),
            waited: 3,
            failed: true,
            failure: Some(("shots".into(), "3 scenes differ".into())),
        }],
        cargo_runs: vec![FinishedRun {
            started_at: FROM + 6,
            failed: true,
            failed_tests: vec!["health::a_test".into()],
        }],
        agents_started: 1,
        agents_ended: 2,
        ended_without_landing: vec!["abc with #7".into()],
        stopped: vec!["#3".into()],
        added: vec!["#10".into(), "#11".into()],
    };
    assert_eq!(
        texts(&happened),
        [
            "window: the last 10m",
            "items landed: 2 (#7, #9)",
            "landings failed: 1 (fix stopped at checks)",
            "reviews: 2 run, 2 findings raised, 2 confirmed, 1 dropped",
            "app builds: 1 finished, 1 failed (bae mac: shots: 3 scenes differ)",
            "test runs: 1 finished, 1 failed (health::a_test)",
            "agents: 1 started, 2 ended; ended without landing: abc with #7",
            "items: 2 added, 1 stopped",
        ]
    );
}

#[test]
fn a_long_list_of_failures_names_the_first_three() {
    let names: Vec<String> = (1..=5).map(|n| format!("#{n}")).collect();
    assert_eq!(listed(&names), "#1, #2, #3 and 2 more");
}

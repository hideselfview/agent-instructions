use super::*;
use crate::land_run::Landing;

fn landing(landed: bool) -> Landing {
    Landing {
        branch: Some("fix".into()),
        landed,
        last_step: Some("checks".into()),
    }
}

#[test]
fn a_quiet_window_says_nothing_landed_and_nothing_failed() {
    assert_eq!(
        since_line("bae", &Happened::default()),
        "bae: nothing landed; failed: 0 landings, 0 app builds, 0 test runs"
    );
}

#[test]
fn each_failure_is_counted_and_each_agent_that_ended_without_landing_is_named() {
    let happened = Happened {
        landed: vec!["#7".into(), "#9".into()],
        landings: vec![landing(true), landing(false), landing(false)],
        app_builds: vec![RunRow {
            started_at: 1,
            repo: "bae".into(),
            lane: "mac".into(),
            waited: 3,
            failed: true,
            failure: Some(("shots".into(), "3 scenes differ".into())),
        }],
        cargo_runs: vec![
            FinishedRun {
                started_at: 2,
                failed: false,
                failed_tests: Vec::new(),
            },
            FinishedRun {
                started_at: 3,
                failed: true,
                failed_tests: vec!["health::a_test".into()],
            },
        ],
        ended_without_landing: vec!["abc with #7".into()],
    };
    assert_eq!(
        since_line("bae", &happened),
        "bae: 2 landed (#7, #9); failed: 2 landings, 1 app build, 1 test run; ended without landing: abc with #7"
    );
}

#[test]
fn a_long_list_names_the_first_three() {
    let names: Vec<String> = (1..=5).map(|n| format!("#{n}")).collect();
    assert_eq!(listed(&names), "#1, #2, #3 and 2 more");
}

use super::*;
use crate::shots_cache;

#[test]
fn a_run_grouped_by_cause_reads_the_records_its_cached_report_holds() {
    let scratch = crate::testing::Scratch::new("shots-causes");
    let places = scratch.places();
    let key = Key {
        repo: "demo".to_string(),
        commit: "a".repeat(40),
        lane: Lane::MAC,
        environment: "26B131-17C529".to_string(),
        prefix: "mac.".to_string(),
        versions: crate::shots_program::Versions {
            capture: "c".repeat(16),
            comparison: "b".repeat(16),
        },
    };
    let cached = shots_cache::stage(&places, &key)
        .unwrap()
        .finish(1, "FAIL x\n")
        .unwrap();
    let missing = read_run(&cached).expect_err("refused").text();
    assert!(
        missing.contains("writes its findings as records"),
        "{missing}"
    );
    std::fs::create_dir_all(cached.report()).unwrap();
    std::fs::write(
        cached.findings_json(),
        r#"{"findings": [{"scene": "mac.a", "level": "warning", "component": "MacRow", "kind": "region", "sentence": "s"}], "scenes": ["mac.a"], "boards": {"mac.a": "h"}}"#,
    )
    .unwrap();
    let text = shot_causes::text(&read_run(&cached).unwrap());
    assert!(
        text.starts_with("1 finding in 1 of the 1 scene the run checked, grouped by cause"),
        "{text}"
    );
}

fn run_key(environment: &str, capture: &str, comparison: &str) -> Key {
    Key {
        repo: "demo".to_string(),
        commit: "a".repeat(40),
        lane: Lane::MAC,
        environment: environment.to_string(),
        prefix: "mac.".to_string(),
        versions: crate::shots_program::Versions {
            capture: capture.to_string(),
            comparison: comparison.to_string(),
        },
    }
}

#[test]
fn findings_print_the_newest_run_an_older_shots_program_made_and_say_so() {
    let scratch = crate::testing::Scratch::new("shots-older-program");
    let places = scratch.places();
    let program = Path::new("/nonexistent/builds");
    let commit = "a".repeat(40);
    let find = || printable_run(&places, "demo", &commit, Lane::MAC, "mac.", program);
    let error = find().expect_err("no run is cached").text();
    assert!(error.contains("no run of mac. on mac is cached"), "{error}");
    let first = run_key("env", "old-capture", "old-comparison");
    shots_cache::stage(&places, &first)
        .unwrap()
        .finish_at(1, "FAIL older\n", 100)
        .unwrap();
    let second = run_key("env", "new-capture", "new-compare");
    shots_cache::stage(&places, &second)
        .unwrap()
        .finish_at(1, "FAIL newer\n", 200)
        .unwrap();
    let found = find().unwrap();
    assert_eq!(
        found.key, second,
        "the newest run, whichever program made it"
    );
    assert_eq!(found.findings, "FAIL newer\n");
    let said = older_program_note(&found).expect("the run is of another program");
    assert!(
        said.contains("new-capture") && said.contains("new-compare"),
        "{said}"
    );
    let current = run_key(
        "env",
        &crate::shots_program::versions(boards::app_build::Platform::Mac).capture,
        &crate::shots_program::versions(boards::app_build::Platform::Mac).comparison,
    );
    let made = shots_cache::stage(&places, &current)
        .unwrap()
        .finish_at(1, "FAIL current\n", 50)
        .unwrap();
    assert_eq!(
        find().unwrap().key,
        current,
        "this program's own run comes first"
    );
    assert!(older_program_note(&made).is_none());
}

#[test]
fn the_plain_findings_are_the_records_never_the_stored_build_log() {
    let scratch = crate::testing::Scratch::new("shots-plain");
    let places = scratch.places();
    let log = "builds shots: ./app-android/shots-capture.sh\n> Task :app:assemble\nBUILD SUCCESSFUL in 2m\nmac.a: warning: the log's own line\n";
    let cached = shots_cache::stage(&places, &run_key("env", "c", "v"))
        .unwrap()
        .finish(0, log)
        .unwrap();
    let missing = read_run(&cached).expect_err("no records").text();
    assert!(
        missing.contains("writes its findings as records"),
        "{missing}"
    );
    std::fs::create_dir_all(cached.report()).unwrap();
    std::fs::write(
        cached.findings_json(),
        r#"{"findings": [{"scene": "mac.a", "level": "warning", "kind": "region", "sentence": "The pictures differ"}, {"scene": "mac.b", "level": "finding", "kind": "missing", "sentence": "An element is missing"}], "scenes": ["mac.a", "mac.b", "mac.c"], "boards": {}}"#,
    )
    .unwrap();
    assert_eq!(
        shot_causes::lines(&read_run(&cached).unwrap()),
        "mac.a: warning: The pictures differ\nmac.b: finding: An element is missing\n2 findings in 2 of the 3 scenes the run checked\n"
    );
}

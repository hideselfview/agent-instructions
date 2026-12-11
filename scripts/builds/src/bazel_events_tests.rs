use super::*;

/// Bazel 9.3.3's event file of a build of nine actions through NativeLink on
/// 2026-12-10, copied 25 seconds in: a genrule had failed, three that the
/// cache answered were done, and one that sleeps was still to run. Only the
/// kinds of event that `parse` reads are kept.
const RUNNING: &str = include_str!("bazel_events/running.json");

/// The same file once the build finished, with the same kinds of event.
const FINISHED: &str = include_str!("bazel_events/finished.json");

/// A running build's file gives its targets so far, the one still open, its
/// last progress line's counts and the failed action.
#[test]
fn a_running_builds_file_reads_as_its_progress_so_far() {
    assert_eq!(
        parse(RUNNING).unwrap(),
        Progress {
            targets: 8,
            targets_done: 7,
            targets_failed: 1,
            open: vec!["//:slow".to_string()],
            actions: Some((4, 9)),
            failures: vec![
                "//:broken: Genrule returned a non-zero exit code when running remotely"
                    .to_string()
            ],
        }
    );
}

/// A finished build's file has every target done and none open.
#[test]
fn a_finished_builds_file_has_every_target_done() {
    let progress = parse(FINISHED).unwrap();
    assert_eq!(
        (
            progress.targets,
            progress.targets_done,
            progress.targets_failed,
            progress.open.len()
        ),
        (8, 8, 1, 0)
    );
    assert_eq!(progress.failures.len(), 1);
}

/// A last line that Bazel is still writing, here the failed target's,
/// waits for the next read, and a whole line that is not JSON is an error.
#[test]
fn a_line_still_being_written_waits_and_a_broken_one_fails() {
    let cut = &RUNNING[..RUNNING.len() - 40];
    let read = parse(cut).unwrap();
    assert_eq!((read.targets_done, read.targets_failed), (6, 0));
    assert!(parse("{\"id\":\n").is_err());
}

/// Bazel's terminal progress, with its control sequences, reads like its
/// plain lines, and a test target is done when its summary comes, failed
/// when its test failed.
#[test]
fn terminal_progress_and_a_failed_test_read() {
    let label = "//bae-types:unit_tests";
    let events = [
        serde_json::json!({"id": {"targetConfigured": {"label": label}}}),
        serde_json::json!({"id": {"progress": {"opaqueCount": 1}}, "progress": {"stderr": "\x1b[1A\x1b[K[1,288 / 1,391] Compiling Rust proc-macro x (27 files) [for tool]; 43s remote, disk-cache, remote-cache ... (10 actions, 9 running)\n"}}),
        serde_json::json!({"id": {"targetCompleted": {"label": label}}, "children": [{"testResult": {"label": label}}, {"testSummary": {"label": label}}], "completed": {"success": true}}),
        serde_json::json!({"id": {"progress": {"opaqueCount": 2}}, "progress": {"stderr": "\r\x1b[1A\x1b[K[1,389 / 1,391] [Sched] Compiling Rust bin unit_tests (66 files)\n"}}),
    ];
    let text = |events: &[Value]| {
        events
            .iter()
            .map(|event| format!("{event}\n"))
            .collect::<String>()
    };
    let built = parse(&text(&events)).unwrap();
    assert_eq!(built.actions, Some((1389, 1391)));
    assert_eq!((built.targets_done, built.open.len()), (0, 1));
    let mut tested = events.to_vec();
    tested.push(serde_json::json!({"id": {"testSummary": {"label": label}}, "testSummary": {"overallStatus": "FAILED"}}));
    let tested = parse(&text(&tested)).unwrap();
    assert_eq!(
        (
            tested.targets_done,
            tested.targets_failed,
            tested.open.len()
        ),
        (1, 1, 0)
    );
    assert_eq!(tested.failures, vec!["//bae-types:unit_tests: test FAILED"]);
}

/// A test's folder is under the output of the configuration it ran in, which
/// the events name apart.
#[test]
fn a_tests_outputs_are_in_the_testlogs_of_its_configuration() {
    let text = concat!(
        r#"{"id":{"configuration":{"id":"c1"}},"configuration":{"mnemonic":"darwin_arm64-dbg"}}"#,
        "\n",
        r#"{"id":{"testResult":{"label":"//bae-macos/bae:baeShots","configuration":{"id":"c1"}}},"testResult":{}}"#,
        "\n",
    );
    assert_eq!(
        test_folders_in(text).unwrap(),
        [(
            "//bae-macos/bae:baeShots".to_string(),
            PathBuf::from("darwin_arm64-dbg/testlogs/bae-macos/bae/baeShots")
        )]
    );
}

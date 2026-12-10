use super::*;

fn invocation(verb: Verb, args: &[&str], priority: Priority, download: Download) -> Invocation {
    Invocation {
        checkout: PathBuf::from("/w"),
        verb,
        args: args.iter().map(|arg| arg.to_string()).collect(),
        priority,
        purpose: Purpose::Agent,
        download,
    }
}

/// A test runs on the scheduler at its priority, downloads only the test
/// reports, and writes its events to the run's BEP file; the caller's words
/// come last.
#[test]
fn a_test_gets_the_remote_config_its_priority_and_a_bep_file() {
    let words = words(
        &invocation(
            Verb::Test,
            &["//bae-store:unit_tests", "--test_filter=opens"],
            Priority::First,
            Download::Reports,
        ),
        "id-1",
        Path::new("/v/.tmp/run/bep-id-1.json"),
    );
    assert_eq!(
        words,
        [
            "test",
            "--remote_execution_priority=1",
            "--remote_download_minimal",
            r"--remote_download_regex=.*/test\.(xml|log)$",
            "--invocation_id=id-1",
            "--build_event_json_file=/v/.tmp/run/bep-id-1.json",
            "//bae-store:unit_tests",
            "--test_filter=opens",
        ]
    );
}

#[test]
fn the_person_s_build_goes_first_and_a_download_keeps_bazel_s_default() {
    let words = words(
        &invocation(
            Verb::Build,
            &["//:app"],
            Priority::Person,
            Download::TopLevel,
        ),
        "id-2",
        Path::new("/b.json"),
    );
    assert_eq!(
        words,
        [
            "build",
            "--remote_execution_priority=2",
            "--invocation_id=id-2",
            "--build_event_json_file=/b.json",
            "//:app",
        ]
    );
    assert_eq!(priority_number(Priority::Normal), 0);
}

/// A verb that reads Bazel's graph or its server gets none of what an
/// executing verb gets.
#[test]
fn a_query_info_or_shutdown_gets_only_the_caller_s_words() {
    for verb in [
        Verb::Query,
        Verb::Cquery,
        Verb::Aquery,
        Verb::Info,
        Verb::Shutdown,
    ] {
        let words = words(
            &invocation(verb, &["deps(//a)"], Priority::Normal, Download::Reports),
            "id",
            Path::new("/b.json"),
        );
        assert_eq!(words, [verb.word(), "deps(//a)"], "{verb:?}");
        assert!(!verb.executes());
    }
}

#[test]
fn builds_refuses_every_other_verb_and_names_it() {
    assert_eq!(Verb::of("test").unwrap(), Verb::Test);
    let clean = Verb::of("clean").unwrap_err().text();
    assert!(
        clean.starts_with("builds bazel refuses clean: it throws away the output base"),
        "{clean}"
    );
    for verb in ["sync", "fetch", "mod", "vendor", "coverage"] {
        let said = Verb::of(verb).unwrap_err().text();
        assert!(
            said.starts_with(&format!(
                "builds bazel refuses {verb}: builds bazel runs build, test, run"
            )),
            "{said}"
        );
    }
}

#[test]
fn the_targets_are_the_words_that_are_no_flags_before_a_double_dash() {
    let args: Vec<String> = [
        "//a:t",
        "--test_filter=x",
        "-//a:skip",
        "//b/...",
        "--",
        "arg",
    ]
    .iter()
    .map(|word| word.to_string())
    .collect();
    assert_eq!(targets(&args), ["//a:t", "//b/..."]);
}

/// A fake clock: each sleep moves it on.
struct Fake(Duration);

impl Clock for Fake {
    fn now(&mut self) -> Duration {
        self.0
    }

    fn sleep(&mut self, time: Duration) {
        self.0 += time;
    }
}

/// A paused invocation says so when it starts to wait and once a minute
/// after, waits through a pause it cannot read, and starts when the pause
/// ends, however long that takes.
#[test]
fn a_paused_invocation_waits_saying_so_each_minute_until_the_pause_ends() {
    let pause = Pause {
        by: "coordinator".to_string(),
        since: 0,
        why: "test".to_string(),
    };
    // Paused for 10 minutes of looks, unreadable for one look among them.
    let looks = (PAUSE_SAY.as_secs() * 10 / PAUSE_LOOK.as_secs()) as usize;
    let mut look = 0;
    let mut read = || {
        look += 1;
        match look {
            3 => Err(Fail::Message("the pause file holds junk".to_string())),
            n if n <= looks => Ok(Some(pause.clone())),
            _ => Ok(None),
        }
    };
    let mut clock = Fake(Duration::ZERO);
    let mut said = Vec::new();
    wait_while_paused(&mut read, &mut clock, &mut |line| said.push(line));
    assert_eq!(clock.0, PAUSE_LOOK * looks as u32);
    assert_eq!(said.len(), 10, "{said:#?}");
    assert!(
        said[0].starts_with("builds is paused by coordinator since ")
            && said[0].ends_with(": test; this build starts when it ends"),
        "{}",
        said[0]
    );
}

#[test]
fn an_invocation_when_builds_runs_waits_for_nothing() {
    let mut clock = Fake(Duration::ZERO);
    let mut said = Vec::new();
    wait_while_paused(&mut || Ok(None), &mut clock, &mut |line| said.push(line));
    assert_eq!((clock.0, said.len()), (Duration::ZERO, 0));
}

#[test]
fn a_scheduler_that_is_not_ready_refuses_the_build() {
    let scratch = crate::testing::Scratch::new("bazel-not-ready");
    let said = require_scheduler(&scratch.dir.join("READY"), "127.0.0.1:9")
        .unwrap_err()
        .text();
    assert!(said.contains("READY is missing"), "{said}");
    assert!(said.contains("builds host list"), "{said}");
    std::fs::write(scratch.dir.join("READY"), "").unwrap();
    // Nothing listens on the discard port.
    let said = require_scheduler(&scratch.dir.join("READY"), "127.0.0.1:9")
        .unwrap_err()
        .text();
    assert!(said.contains("gives no answer at 127.0.0.1:9"), "{said}");
}

#[test]
fn the_commands_that_built_before_bazel_name_builds_bazel() {
    let said = no_longer_builds("cargo", "").text();
    assert_eq!(
        said,
        "builds cargo no longer builds or tests: run `builds bazel test //<package>:<target> [--test_arg=<name>]` (`builds help`, BAZEL)"
    );
    let system = crate::system::System::from_setting(None).unwrap();
    let said = crate::cargo::cmd_cargo(&system, &["test".to_string()])
        .unwrap_err()
        .text();
    assert!(
        said.starts_with("builds cargo no longer builds or tests"),
        "{said}"
    );
}

/// The events of a real `bazel test` of one target with a failing test, run
/// on the scheduler with only the test reports downloaded.
const FAILED_TEST: &str = include_str!("testing/bep-failed-test.json");

const EXEC_ROOT: &str =
    "/Volumes/Builds/bazel/root/f9869c892930a12dca51d0c320e5ae15/execroot/_main";

#[test]
fn a_remote_test_s_log_is_where_bazel_downloads_it() {
    let events = parse_events(FAILED_TEST).unwrap();
    let reports = format!("{EXEC_ROOT}/bazel-out/darwin_arm64-dbg/testlogs/bae-types/unit_tests");
    assert_eq!(
        events.tests,
        [TestTarget {
            label: "//bae-types:unit_tests".to_string(),
            status: "FAILED".to_string(),
            ms: 205,
            log: Some(PathBuf::from(format!("{reports}/test.log"))),
            xml: Some(PathBuf::from(format!("{reports}/test.xml"))),
        }]
    );
    // The target built; its test failed.
    assert!(events.failed_builds.is_empty());
    assert_eq!(events.failed_targets(), ["//bae-types:unit_tests"]);
}

#[test]
fn a_failed_test_prints_its_log_then_the_test_times() {
    let events = parse_events(FAILED_TEST).unwrap();
    assert_eq!(
        report(&events),
        [
            format!(
                "test log: {EXEC_ROOT}/bazel-out/darwin_arm64-dbg/testlogs/bae-types/unit_tests/test.log (//bae-types:unit_tests)"
            ),
            "test times: 1 test target in 0.2 s in all".to_string(),
            "test times: slowest target 1: 0.2 s //bae-types:unit_tests (failed)".to_string(),
        ]
    );
}

/// A local test's reports have `file://` URIs; a target that failed to build
/// has no test summary.
#[test]
fn a_local_test_s_log_is_its_file_and_a_failed_build_is_a_failed_target() {
    let text = [
        r#"{"id":{"targetCompleted":{"label":"//a:lib","configuration":{"id":"c"}}},"completed":{}}"#,
        r#"{"id":{"testResult":{"label":"//a:t","run":1,"shard":1,"attempt":1,"configuration":{"id":"c"}}},"testResult":{"testActionOutput":[{"name":"test.log","uri":"file:///out/a%20b/test.log"}],"status":"PASSED"}}"#,
        r#"{"id":{"testSummary":{"label":"//a:t","configuration":{"id":"c"}}},"testSummary":{"overallStatus":"FLAKY","totalRunDurationMillis":"1500"}}"#,
    ]
    .join("\n");
    let events = parse_events(&text).unwrap();
    assert_eq!(events.failed_builds, ["//a:lib"]);
    assert_eq!(
        events.tests[0].log,
        Some(PathBuf::from("/out/a b/test.log"))
    );
    // A flaky test passed in the end.
    assert_eq!(events.failed_targets(), ["//a:lib"]);
}

/// The slowest targets and test cases are listed, at most five of each.
#[test]
fn the_test_times_list_the_slowest_targets_and_cases() {
    let tests: Vec<TestTarget> = (1..=7)
        .map(|n| TestTarget {
            label: format!("//a:t{n}"),
            status: "PASSED".to_string(),
            ms: n * 1000,
            ..TestTarget::default()
        })
        .collect();
    let scratch = crate::testing::Scratch::new("bazel-test-times");
    let xml = scratch.dir.join("test.xml");
    std::fs::write(
        &xml,
        r#"<testsuites><testsuite name="a/t1">
<testcase name="opens" classname="store" time="0.3"></testcase>
<testcase name="closes" classname="store" time="1.5"><failure message="no"></failure></testcase>
</testsuite></testsuites>"#,
    )
    .unwrap();
    let lines = test_times(&tests, cases_of("//a:t1", &xml));
    assert_eq!(
        lines,
        [
            "test times: 7 test targets in 28.0 s in all",
            "test times: slowest target 1: 7.0 s //a:t7",
            "test times: slowest target 2: 6.0 s //a:t6",
            "test times: slowest target 3: 5.0 s //a:t5",
            "test times: slowest target 4: 4.0 s //a:t4",
            "test times: slowest target 5: 3.0 s //a:t3",
            "test times: slowest case 1: 1.5 s store closes (failed)",
            "test times: slowest case 2: 0.3 s store opens",
        ]
    );
}

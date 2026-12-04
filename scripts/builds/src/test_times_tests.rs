use std::time::Duration;

use super::*;

fn read(lines: &str) -> Vec<TestTime> {
    let times = TestTimes::default();
    for line in lines.lines() {
        times.line(line);
    }
    times.tests()
}

const SCROLL: &str = "\
Test Case '-[baeUITests.LibraryTests testScroll]' started.
    t =     0.00s Start Test at 2026-12-02 10:00:00.000
    t =     0.01s Set Up
    t =     1.20s Tap \"Albums\" Button
    t =     1.90s Wait for fm.bae.desktop.xcode to idle
    t =    36.00s Checking existence of \"Grid\" Table
Test Case '-[baeUITests.LibraryTests testScroll]' passed (37.500 seconds).
";

#[test]
fn a_test_is_read_with_its_time_and_the_time_of_each_step_in_it() {
    let tests = read(SCROLL);
    assert_eq!(tests.len(), 1);
    let test = &tests[0];
    assert_eq!(test.name, "baeUITests.LibraryTests testScroll");
    assert!(test.passed);
    assert_eq!(test.seconds, 37.5);
    let idle = test
        .steps
        .read()
        .iter()
        .find(|step| step.activity.starts_with("Wait for"))
        .unwrap();
    assert!((idle.seconds - 34.1).abs() < 1e-9, "{idle:?}");
    let last = test.steps.read().last().unwrap();
    assert!(
        (last.seconds - 1.5).abs() < 1e-9,
        "the last step lasts to the test's end"
    );
}

#[test]
fn a_failed_test_and_the_runner_form_of_the_line_are_read() {
    let tests = read(
        "Test case '-[A b]' started.\n    t =     0.00s Set Up\nTest case '-[A b]' failed on 'My Mac - baeUITests-Runner (123)' (4.250 seconds).\n",
    );
    assert_eq!(tests.len(), 1);
    assert!(!tests[0].passed);
    assert_eq!(tests[0].seconds, 4.25);
}

#[test]
fn lines_that_are_no_part_of_a_test_are_not_read() {
    let tests =
        read("    t =     0.00s Set Up\nTest Suite 'All' started at 10:00\nCompiling foo\n");
    assert!(tests.is_empty());
}

#[test]
fn the_report_ranks_the_slowest_tests_and_steps_and_names_each_stall() {
    let lines = report(&read(SCROLL));
    assert_eq!(lines[0], "1 tests ran in 37.5 s in all");
    assert!(
        lines.contains(&"slowest test 1: 37.5 s baeUITests.LibraryTests testScroll".to_string()),
        "{lines:?}"
    );
    assert!(
        lines
            .iter()
            .any(|line| line.starts_with("slowest step 1: 34.1 s") && line.contains("to idle")),
        "{lines:?}"
    );
    assert!(
        lines
            .iter()
            .any(|line| line.starts_with("stall: ") && line.contains("34.1 s")),
        "{lines:?}"
    );
}

#[test]
fn a_short_wait_is_no_stall_and_a_run_with_no_test_reports_nothing() {
    let quick = "Test Case '-[A b]' started.\n    t =     0.00s Wait for app to idle\n    t =     0.50s Tap\nTest Case '-[A b]' passed (1.000 seconds).\n";
    assert!(
        !report(&read(quick))
            .iter()
            .any(|line| line.starts_with("stall"))
    );
    assert!(report(&[]).is_empty());
}

#[test]
fn a_test_and_a_step_past_their_limits_are_named() {
    let limits = TestLimits {
        per_test: Duration::from_secs(10),
        per_step: Some(Duration::from_secs(7)),
        own: Vec::new(),
    };
    let lines = breaches(&read(SCROLL), &limits);
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert!(
        lines[0].contains("past the limit of 10s a test")
            && lines[0].contains("Wait for fm.bae.desktop.xcode to idle"),
        "{lines:?}"
    );
    assert!(
        lines[1].contains("past the limit of 7s a step"),
        "{lines:?}"
    );
}

#[test]
fn a_test_inside_its_limits_has_no_breach() {
    let limits = TestLimits {
        per_test: Duration::from_secs(60),
        per_step: None,
        own: Vec::new(),
    };
    assert!(breaches(&read(SCROLL), &limits).is_empty());
}

#[test]
fn a_gradle_report_gives_each_test_its_time_and_whether_it_failed() {
    let scratch = crate::testing::Scratch::new("junit-times");
    let folder = scratch.dir.join("test-results/testDebugUnitTest");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(
        folder.join("TEST-fm.bae.A.xml"),
        r#"<?xml version="1.0"?>
<testsuite name="fm.bae.A" tests="2" time="3.0">
  <testcase name="quick" classname="fm.bae.A" time="0.100"/>
  <testcase name="slow" classname="fm.bae.A" time="12.500">
    <failure message="boom">trace</failure>
  </testcase>
</testsuite>"#,
    )
    .unwrap();
    let tests = junit_tests(&scratch.dir.join("test-results"), 0).unwrap();
    assert_eq!(tests.len(), 2);
    assert_eq!(tests[0].name, "fm.bae.A quick");
    assert!(tests[0].passed);
    assert_eq!(tests[1].seconds, 12.5);
    assert!(!tests[1].passed);
    // An earlier run's report is not this run's.
    assert!(
        junit_tests(&scratch.dir.join("test-results"), i64::MAX)
            .unwrap()
            .is_empty()
    );
    // A folder that is not there has no tests.
    assert!(
        junit_tests(&scratch.dir.join("none"), 0)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn a_test_named_in_the_limits_has_its_own_time() {
    let limits = TestLimits {
        per_test: Duration::from_secs(60),
        per_step: None,
        own: vec![("testScroll".to_string(), Duration::from_secs(20))],
    };
    let lines = breaches(&read(SCROLL), &limits);
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(
        lines[0].contains("past the limit of 20s a test"),
        "{lines:?}"
    );
}

#[test]
fn a_step_limit_checks_only_tests_that_report_steps() {
    let limits = TestLimits {
        per_test: Duration::from_secs(60),
        per_step: Some(Duration::from_secs(4)),
        own: Vec::new(),
    };
    assert!(breaches(&read(SWIFT_TESTING), &limits).is_empty());
    let mut lines = SWIFT_TESTING.to_string();
    lines.push_str(SCROLL);
    let breached = breaches(&read(&lines), &limits);
    assert_eq!(breached.len(), 1, "{breached:?}");
    assert!(breached[0].contains("testScroll"), "{breached:?}");
}

#[test]
fn a_nextest_line_that_ends_a_test_gives_its_time() {
    let passed = nextest_line("        PASS [   1.810s] (137/137) builds::bin/builds a::tests::b")
        .unwrap()
        .unwrap();
    assert_eq!(passed.name, "a::tests::b");
    assert_eq!(passed.seconds, 1.81);
    assert!(passed.passed);
    let failed = nextest_line("        FAIL [  12.000s] ( 3/9) c d::e")
        .unwrap()
        .unwrap();
    assert!(!failed.passed);
    assert_eq!(failed.name, "d::e");
    for other in [
        "       START c d::e",
        "        SLOW [> 60.000s] c d::e",
        "     Summary [   3.4s] 137 tests run: 137 passed",
        "test a::b ... ok",
    ] {
        assert_eq!(nextest_line(other).unwrap(), None, "{other}");
    }
    let error = nextest_line("        PASS [ soon] c d::e")
        .unwrap_err()
        .text();
    assert!(error.contains("no number of seconds"), "{error}");
}

const SWIFT_TESTING: &str = "\
◇ Test run started.
↳ Testing Library Version: 2403
◇ Suite \"Catalog plural forms\" started.
◇ Test \"each count key has the locale's plural categories\" started.
◇ Test case passing 1 argument key → \"%lld releases\" to \"each count key has the locale's plural categories\" started.
\u{200b}◇ Test case passing 1 argument key → \"%llu files\" to \"each count key has the locale's plural categories\" started.
2026-12-02 13:03:14.399789-0500 bae[99333:122099065] [Connection] Unable to get remoteObjectProxy
\u{200b}✔ Test \"each count key has the locale's plural categories\" with 3 test cases passed after 2.287 seconds.
◇ Test \"English words one as singular\" started.
✔ Test \"English words one as singular\" passed after 0.054 seconds.
✘ Test \"Polish tells 1, 2-4 and 5+ apart\" failed after 0.066 seconds with 2 issues.
✔ Test lightboxOpens() passed after 0.500 seconds.
✘ Suite \"Catalog plural forms\" failed after 2.409 seconds with 2 issues.
✔ Suite CoverLightboxTests passed after 2.671 seconds.
✔ Test run with 14 tests in 5 suites passed after 6.305 seconds.
";

#[test]
fn swift_testing_tests_and_suites_are_read_with_their_times() {
    let tests = read(SWIFT_TESTING);
    let seen: Vec<(&str, f64, bool, bool)> = tests
        .iter()
        .map(|test| (test.name.as_str(), test.seconds, test.passed, test.is_suite))
        .collect();
    assert_eq!(
        seen,
        vec![
            (
                "each count key has the locale's plural categories",
                2.287,
                true,
                false
            ),
            ("English words one as singular", 0.054, true, false),
            ("Polish tells 1, 2-4 and 5+ apart", 0.066, false, false),
            ("lightboxOpens()", 0.5, true, false),
            ("Catalog plural forms", 2.409, false, true),
            ("CoverLightboxTests", 2.671, true, true),
        ]
    );
    assert!(tests.iter().all(|test| test.steps == Steps::NotReported));
}

#[test]
fn the_report_counts_swift_testing_tests_and_lists_its_suites_apart() {
    let lines = report(&read(SWIFT_TESTING));
    assert_eq!(lines[0], "4 tests ran in 2.9 s in all", "{lines:?}");
    assert!(
        lines.contains(&"slowest suite 1: 2.7 s CoverLightboxTests".to_string()),
        "{lines:?}"
    );
    assert!(
        lines
            .iter()
            .any(|line| line.contains("(failed)") && line.contains("Polish")),
        "{lines:?}"
    );
}

#[test]
fn a_swift_testing_test_has_the_limit_of_a_test_and_a_suite_only_one_that_names_it() {
    let limits = TestLimits {
        per_test: Duration::from_secs(2),
        per_step: None,
        own: vec![("CoverLightboxTests".to_string(), Duration::from_secs(1))],
    };
    let lines = breaches(&read(SWIFT_TESTING), &limits);
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert!(lines[0].starts_with("each count key"), "{lines:?}");
    assert!(
        lines[1].starts_with("suite CoverLightboxTests took 2.7 s"),
        "{lines:?}"
    );
}

#[test]
fn a_swift_testing_line_with_no_readable_time_is_named() {
    let times = TestTimes::default();
    times.line("✔ Test \"a\" passed after soon seconds.");
    assert!(times.tests().is_empty());
    assert_eq!(times.unread().len(), 1);
    assert!(times.unread()[0].contains("no number of seconds"));
}

#[test]
fn an_xctest_test_with_no_start_line_is_named_when_a_step_limit_applies() {
    let limits = TestLimits {
        per_test: Duration::from_secs(60),
        per_step: Some(Duration::from_secs(4)),
        own: Vec::new(),
    };
    let lines = breaches(
        &read("Test Case '-[A b]' passed (1.000 seconds).\n"),
        &limits,
    );
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(lines[0].contains("has no step times"), "{lines:?}");
}

#[test]
fn the_report_names_an_xctest_test_whose_start_line_was_not_read() {
    let lines = report(&read("Test Case '-[A b]' passed (1.000 seconds).\n"));
    assert!(
        lines.contains(&"A b has no step times: its start line was not read".to_string()),
        "{lines:?}"
    );
    assert!(
        !report(&read(SWIFT_TESTING))
            .iter()
            .any(|line| line.contains("no step times")),
        "a run that prints no steps is not named"
    );
}

fn limits(seconds: u64) -> TestLimits {
    TestLimits {
        per_test: Duration::from_secs(seconds),
        per_step: None,
        own: Vec::new(),
    }
}

/// A test that began and has not ended is named once it runs past its limit
/// and the margin, and not before.
#[test]
fn a_test_that_has_not_ended_is_an_overrun_past_its_limit_and_the_margin() {
    let times = TestTimes::default();
    let began = std::time::Instant::now();
    times.line_at(
        "Test Case '-[baeUITests.LibraryTests testScroll]' started.",
        began,
    );
    let within = began + Duration::from_secs(10) + OVERRUN_MARGIN;
    assert_eq!(times.overrun_at(&limits(10), within), None);
    let said = times
        .overrun_at(&limits(10), within + Duration::from_secs(5))
        .expect("past the limit and the margin");
    assert!(
        said.starts_with("baeUITests.LibraryTests testScroll began ")
            && said.contains("has not ended, past the limit of 10s a test"),
        "{said}"
    );
}

#[test]
fn a_test_that_ended_is_no_overrun() {
    let times = TestTimes::default();
    for line in SCROLL.lines() {
        times.line(line);
    }
    let later = std::time::Instant::now() + Duration::from_secs(3600);
    assert_eq!(times.overrun_at(&limits(10), later), None);
}

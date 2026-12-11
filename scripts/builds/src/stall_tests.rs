use super::*;
use crate::bazel_events::Progress;

const MINUTE: u64 = MINUTE_MS;

fn properties(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(name, value)| (name.to_string(), value.to_string()))
        .collect()
}

/// A Mac's worker, as the scheduler lists it.
fn mac() -> Worker {
    Worker {
        id: "m1-1f1f4bd9-1256-65e8-9064-1ab3111e5356".into(),
        running_actions: 0,
        max_inflight_tasks: 9,
        is_draining: false,
        platform_properties: properties(&[
            ("OSFamily", "macos"),
            ("cpu_arch", "arm64"),
            ("pool", "main"),
            ("cpu_count", "9"),
            ("simulator", "0"),
            ("display", "0"),
        ]),
        available_platform_properties: BTreeMap::new(),
    }
}

/// A queued step that asks for <asks>, queued at <since_ms>.
fn step(since_ms: u64, asks: &[(&str, &str)]) -> Queued {
    Queued {
        operation_id: "op".into(),
        queued_since_ms: since_ms,
        priority: 0,
        platform_properties: properties(asks),
    }
}

const MAC_ASKS: [(&str, &str); 4] = [
    ("OSFamily", "macos"),
    ("cpu_arch", "arm64"),
    ("pool", "main"),
    ("cpu_count", "1"),
];

const LINUX_X86: [(&str, &str); 4] = [
    ("OSFamily", "linux"),
    ("cpu_arch", "x86_64"),
    ("pool", "main"),
    ("cpu_count", "1"),
];

fn owner(run: &str, command: &str) -> crate::bazel::Owner {
    crate::bazel::Owner {
        run: run.into(),
        checkout: "/w/side-10".into(),
        repo: Some("agent-instructions".into()),
        project: Some("builds".into()),
        claim: None,
        agent: Some("a8c1".into()),
        command: command.into(),
    }
}

fn progress(done: u64, running: u64, waiting: u64) -> Progress {
    Progress {
        actions: Some((done, 50)),
        running,
        waiting,
        ..Progress::default()
    }
}

fn run(id: &str, events: Option<Progress>) -> Running {
    Running {
        owner: owner(id, "test //a:b"),
        events: Ok(events),
    }
}

/// A step that asks for a Linux x86_64 worker, which only Macs and an arm64
/// box could offer, waits for ever: it is unoffered once it has waited two
/// minutes, and not before.
#[test]
fn a_step_that_no_worker_and_no_box_offers_is_unoffered_after_two_minutes() {
    let workers = [mac()];
    let queued = [step(0, &LINUX_X86), step(0, &MAC_ASKS)];
    assert_eq!(unoffered(&queued, &workers, UNOFFERED_LIMIT - 1), []);
    let found = unoffered(&queued, &workers, UNOFFERED_LIMIT);
    assert_eq!(found.len(), 1);
    assert_eq!(
        found[0].words(),
        "OSFamily=linux, cpu_arch=x86_64, cpu_count=1, pool=main"
    );
}

/// A Linux arm64 step waits for a box that builds would start, so it is not
/// unoffered; a step for more cores than any worker has is.
#[test]
fn a_box_offers_linux_arm64_and_a_count_above_every_workers_is_unoffered() {
    let workers = [mac()];
    let linux = [
        ("OSFamily", "linux"),
        ("cpu_arch", "arm64"),
        ("pool", "main"),
    ];
    let many = [
        ("OSFamily", "macos"),
        ("cpu_arch", "arm64"),
        ("pool", "main"),
        ("cpu_count", "10"),
    ];
    let queued = [step(0, &linux), step(0, &many)];
    let found = unoffered(&queued, &workers, UNOFFERED_LIMIT);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].asks["cpu_count"], "10");
}

/// With no worker connected nothing is unoffered, and a property that the
/// scheduler does not match is no reason.
#[test]
fn no_connected_worker_and_unmatched_properties_make_nothing_unoffered() {
    let queued = [step(0, &LINUX_X86)];
    assert_eq!(unoffered(&queued, &[], UNOFFERED_LIMIT), []);
    let signing = [
        ("OSFamily", "macos"),
        ("cpu_arch", "arm64"),
        ("pool", "main"),
        ("signing", "1"),
        ("host", "m9"),
    ];
    assert_eq!(
        unoffered(&[step(0, &signing)], &[mac()], UNOFFERED_LIMIT),
        []
    );
}

/// A run that waits while a queued step is unoffered is stalled on no
/// worker, until builds has told of it.
#[test]
fn a_waiting_run_with_an_unoffered_step_stalls_until_told() {
    let mut watch = Watch::default();
    let runs = [run("1-1", Some(progress(3, 0, 5)))];
    let workers = [mac()];
    let queued = [step(0, &LINUX_X86)];
    let stalls = watch.read(UNOFFERED_LIMIT, &runs, Some(&workers), Some(&queued));
    assert_eq!(stalls.len(), 1);
    assert_eq!(stalls[0].kind, Kind::NoWorker);
    let text = stalls[0].text();
    assert!(text.contains("Agent: a8c1."), "{text}");
    assert!(text.contains("Worktree: /w/side-10."), "{text}");
    assert!(text.contains("Command: bazel test //a:b."), "{text}");
    assert!(text.contains("OSFamily=linux, cpu_arch=x86_64"), "{text}");
    assert!(
        text.contains("m1: OSFamily=macos, cpu_arch=arm64, pool=main"),
        "{text}"
    );
    let again = watch.read(
        UNOFFERED_LIMIT + MINUTE,
        &runs,
        Some(&workers),
        Some(&queued),
    );
    assert_eq!(again, stalls, "a stall that nobody was told of comes again");
    watch.told(&stalls[0]);
    let after = watch.read(
        UNOFFERED_LIMIT + 2 * MINUTE,
        &runs,
        Some(&workers),
        Some(&queued),
    );
    assert_eq!(after, []);
}

/// A run with no step waiting is no run that waits for an unoffered step.
#[test]
fn a_run_with_no_waiting_step_does_not_stall_on_an_unoffered_step() {
    let mut watch = Watch::default();
    let runs = [run("1-1", Some(progress(3, 2, 0)))];
    let queued = [step(0, &LINUX_X86)];
    assert_eq!(
        watch.read(UNOFFERED_LIMIT, &runs, Some(&[mac()]), Some(&queued)),
        []
    );
}

/// A run whose finished count stays the same with no step running for ten
/// minutes is stalled; a step that runs, or a count that moves, starts the
/// ten minutes again.
#[test]
fn a_run_with_no_progress_and_no_running_step_stalls_after_ten_minutes() {
    let mut watch = Watch::default();
    let read = |watch: &mut Watch, at: u64, done, running| {
        watch.read(
            at,
            &[run("1-1", Some(progress(done, running, 4)))],
            None,
            None,
        )
    };
    assert_eq!(read(&mut watch, 0, 3, 0), []);
    assert_eq!(read(&mut watch, 9 * MINUTE, 3, 0), []);
    // A step ran: the stretch starts again.
    assert_eq!(read(&mut watch, 9 * MINUTE + 1, 3, 1), []);
    assert_eq!(read(&mut watch, 19 * MINUTE, 3, 0), []);
    // The count moved.
    assert_eq!(read(&mut watch, 19 * MINUTE + 1, 4, 0), []);
    assert_eq!(read(&mut watch, 29 * MINUTE, 4, 0), []);
    let stalls = read(&mut watch, 29 * MINUTE + 1, 4, 0);
    assert_eq!(stalls.len(), 1);
    assert_eq!(stalls[0].kind, Kind::NoProgress);
    assert!(
        stalls[0].why.contains("stayed at 4 of 50 for 10 minutes"),
        "{}",
        stalls[0].why
    );
}

/// A run that executes and has no event file for two minutes waits for its
/// server; a query writes none and does not stall.
#[test]
fn a_client_with_no_event_file_for_two_minutes_waits_for_its_server() {
    let mut watch = Watch::default();
    let runs = [run("1-1", None)];
    assert_eq!(watch.read(0, &runs, None, None), []);
    assert_eq!(watch.read(SERVER_WAIT_LIMIT - 1, &runs, None, None), []);
    let stalls = watch.read(SERVER_WAIT_LIMIT, &runs, None, None);
    assert_eq!(stalls.len(), 1);
    assert_eq!(stalls[0].kind, Kind::ServerBusy);
    let query = [Running {
        owner: owner("2-2", "query //..."),
        events: Ok(None),
    }];
    assert_eq!(watch.read(0, &query, None, None), []);
    assert_eq!(watch.read(10 * MINUTE, &query, None, None), []);
}

/// The steps no worker offers are a run's own only when no other run waits.
#[test]
fn unoffered_steps_belong_to_the_only_run_that_waits() {
    let waiting = run("1-1", Some(progress(1, 0, 2)));
    let other = run("2-2", Some(progress(1, 3, 0)));
    let also = run("3-3", Some(progress(1, 0, 1)));
    assert!(alone_waiting(&[waiting.clone(), other.clone()], &waiting));
    assert!(!alone_waiting(&[waiting.clone(), also], &waiting));
    assert!(!alone_waiting(&[waiting.clone(), other.clone()], &other));
}

/// A run whose event file cannot be read may wait too, so no other run is the
/// only one that waits.
#[test]
fn a_run_with_an_unreadable_event_file_leaves_no_run_alone() {
    let waiting = run("1-1", Some(progress(1, 0, 2)));
    let unread = Running {
        owner: owner("2-2", "test //c:d"),
        events: Err("reading the file: denied".into()),
    };
    assert!(!alone_waiting(&[waiting.clone(), unread], &waiting));
}

/// A count that is no number is no reason to call a step unoffered.
#[test]
fn a_count_that_is_no_number_is_not_called_unoffered() {
    let garbled = [
        ("OSFamily", "macos"),
        ("cpu_arch", "arm64"),
        ("pool", "main"),
        ("cpu_count", "many"),
    ];
    assert_eq!(
        unoffered(&[step(0, &garbled)], &[mac()], UNOFFERED_LIMIT),
        []
    );
}

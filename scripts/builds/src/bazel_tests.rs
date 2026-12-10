use super::*;

fn invocation(verb: Verb, args: &[&str], priority: Priority, download: Download) -> Invocation {
    Invocation {
        checkout: PathBuf::from("/w"),
        verb,
        args: args.iter().map(|arg| arg.to_string()).collect(),
        priority,
        queue: Queue::InTurn,
        download,
        project: None,
    }
}

/// A test runs at its priority and downloads only the test reports; the
/// caller's words come last.
#[test]
fn a_test_gets_its_priority_and_downloads_only_the_test_reports() {
    let words = words(
        &invocation(
            Verb::Test,
            &["//bae-store:unit_tests", "--test_filter=opens"],
            Priority::First,
            Download::Reports,
        ),
        "id-1",
        Path::new("/v/.invocations/id-1"),
    );
    assert_eq!(
        words,
        [
            "test",
            "--remote_execution_priority=1",
            "--remote_download_minimal",
            r"--remote_download_regex=.*/test\.(xml|log)$",
            "--invocation_id=id-1",
            "--build_event_json_file=/v/.invocations/id-1/events.json",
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
        Path::new("/v/.invocations/id-2"),
    );
    assert_eq!(
        words,
        [
            "build",
            "--remote_execution_priority=3",
            "--invocation_id=id-2",
            "--build_event_json_file=/v/.invocations/id-2/events.json",
            "//:app",
        ]
    );
    assert_eq!(priority_number(Priority::Normal, Queue::InTurn), 0);
}

/// NativeLink runs a higher number first: the person's actions, then the
/// checks a commit or a landing waits on, then items placed first, then the rest.
#[test]
fn blocking_checks_go_after_the_person_s_and_before_every_agent_s() {
    let order = [
        priority_number(Priority::Person, Queue::InTurn),
        priority_number(Priority::Normal, Queue::Blocking),
        priority_number(Priority::First, Queue::InTurn),
        priority_number(Priority::Normal, Queue::InTurn),
    ];
    assert_eq!(order, [3, 2, 1, 0]);
    assert_eq!(priority_number(Priority::Person, Queue::Blocking), 3);
    assert_eq!(priority_number(Priority::First, Queue::Blocking), 2);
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
            Path::new("/v/.invocations/id"),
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

/// An invocation's folder names who runs it while it runs and goes when it
/// ends; `running` reads each folder's owner and Bazel's events; `sweep`
/// deletes one whose process is gone, keeps a running one, and names an
/// entry that is no invocation's.
#[test]
fn an_invocation_s_folder_lives_while_it_runs_and_a_sweep_deletes_an_ended_one() {
    let scratch = crate::testing::Scratch::new("bazel-owner");
    let places = scratch.places();
    let owner = |run: String| Owner {
        run,
        checkout: "/w/side-1".into(),
        repo: Some("bae".into()),
        project: Some("bae".into()),
        claim: Some("a1".into()),
        agent: Some("a1".into()),
        command: "test //crates/x:unit_tests".into(),
    };
    let live = own(&places, "id-1", &owner(crate::remote::job_id())).unwrap();
    let file = places.invocations().join("id-1").join(OWNER_FILE);
    let read: Owner = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    assert_eq!(read, owner(read.run.clone()));
    let gone_run = format!("{}-1", crate::testing::gone_pid());
    let ended = own(&places, "id-2", &owner(gone_run.clone())).unwrap();
    // A process that ends does not delete its folder.
    std::mem::forget(ended);
    std::fs::write(places.invocations().join("junk"), "{").unwrap();
    let events = include_str!("bazel_events/running.json");
    std::fs::write(places.invocations().join("id-1").join(EVENTS_FILE), events).unwrap();
    // The dashboard reads each folder's owner and events, and why an entry
    // names no owner.
    let (mut runs, unread) = running(&places).unwrap();
    runs.sort_by(|a, b| a.owner.run.cmp(&b.owner.run));
    let progress = crate::bazel_events::parse(events).unwrap();
    let mut both = vec![
        Running {
            owner: owner(read.run.clone()),
            events: Ok(Some(progress)),
        },
        Running {
            owner: owner(gone_run),
            events: Ok(None),
        },
    ];
    both.sort_by(|a, b| a.owner.run.cmp(&b.owner.run));
    assert_eq!(runs, both);
    let [unread] = unread.as_slice() else {
        panic!("one entry names no owner: {unread:?}");
    };
    assert!(
        unread.ends_with("/junk is no invocation's folder"),
        "{unread}"
    );
    let holders = crate::job_claim::Holders::read().unwrap();
    let swept = sweep(&places, &holders).unwrap();
    let gone = places.invocations().join("id-2").display().to_string();
    let junk = places.invocations().join("junk").display().to_string();
    assert_eq!(
        (swept.deleted, swept.unexpected, swept.undeleted),
        (vec![gone], vec![junk], Vec::<String>::new())
    );
    assert!(file.is_file());
    drop(live);
    assert!(!file.exists());
}

/// `--affected` gives build and test the targets, which skip what this Mac
/// cannot build as `//...` does, and is refused for the other verbs.
#[test]
fn affected_stands_for_targets_only_in_a_build_or_test() {
    let targets = vec!["//a:a".to_string(), "//b:b_test".to_string()];
    assert_eq!(
        affected_words(Verb::Test, targets.clone()).unwrap(),
        [
            "--skip_incompatible_explicit_targets",
            "//a:a",
            "//b:b_test"
        ]
    );
    let said = affected_words(Verb::Run, targets).unwrap_err().text();
    assert!(
        said.contains("builds bazel run takes no --affected"),
        "{said}"
    );
}

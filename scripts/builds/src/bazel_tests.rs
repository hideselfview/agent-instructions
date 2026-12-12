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
        app: false,
    }
}

/// The words after the startup options, which every command starts with: Bazel
/// restarts a server whose options differ from the last command's.
fn after_startup_options(mut words: Vec<String>) -> Vec<String> {
    let rest = words.split_off(STARTUP_OPTIONS.len());
    assert_eq!(words, STARTUP_OPTIONS);
    rest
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
        after_startup_options(words),
        [
            "test",
            "--repo_contents_cache_gc_max_age=3d",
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
        after_startup_options(words),
        [
            "build",
            "--repo_contents_cache_gc_max_age=3d",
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
/// executing verb gets, but every verb gets the repo contents cache's age.
#[test]
fn a_query_info_or_shutdown_gets_only_the_caller_s_words_and_the_cache_age() {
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
        assert_eq!(
            after_startup_options(words),
            [
                verb.word(),
                "--repo_contents_cache_gc_max_age=3d",
                "deps(//a)"
            ],
            "{verb:?}"
        );
        assert!(!verb.executes());
    }
}

#[test]
fn builds_refuses_every_other_verb_and_names_it() {
    assert_eq!(Verb::of("test").unwrap(), Verb::Test);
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

fn boxes(names: &[&str]) -> impl FnOnce(Option<&str>) -> Result<Vec<String>> {
    let names: Vec<String> = names.iter().map(|name| name.to_string()).collect();
    move |_| Ok(names)
}

fn routed(verb: Verb, args: &[&str], names: &[&str]) -> Route {
    route(
        &invocation(verb, args, Priority::Normal, Download::Reports),
        &BoxConfig::Any,
        false,
        boxes(names),
    )
}

#[test]
fn a_test_runs_its_rust_on_a_connected_box() {
    assert_eq!(
        routed(Verb::Test, &["//a:b"], &["cloud-1"]),
        Route::Box("cloud-1".to_string())
    );
}

#[test]
fn a_build_with_the_check_config_runs_its_rust_on_a_connected_box() {
    assert_eq!(
        routed(Verb::Build, &["--config=check", "//a:b"], &["cloud-1"]),
        Route::Box("cloud-1".to_string())
    );
}

#[test]
fn an_app_build_runs_its_rust_on_the_macs_whatever_box_is_connected() {
    assert!(matches!(
        routed(Verb::Build, &["//app:app"], &["cloud-1"]),
        Route::Macs(_)
    ));
}

#[test]
fn an_app_run_runs_its_rust_on_the_macs_whatever_box_is_connected() {
    assert!(matches!(
        routed(Verb::Run, &["//app:app"], &["cloud-1"]),
        Route::Macs(_)
    ));
}

#[test]
fn an_app_test_runs_its_rust_on_the_macs_whatever_box_is_connected() {
    let mut shots = invocation(
        Verb::Test,
        &["//app:shots"],
        Priority::Normal,
        Download::Reports,
    );
    shots.app = true;
    assert_eq!(
        route(&shots, &BoxConfig::Any, false, boxes(&["cloud-1"])).line(),
        "builds bazel: Rust runs on the Macs (an app's tests or shots)"
    );
}

#[test]
fn a_test_runs_its_rust_on_the_macs_with_no_box() {
    assert_eq!(
        routed(Verb::Test, &["//a:b"], &[]).line(),
        "builds bazel: Rust runs on the Macs (no cloud box is connected)"
    );
}

#[test]
fn a_repo_with_no_box_config_runs_its_rust_on_the_macs() {
    let test = invocation(Verb::Test, &["//a:b"], Priority::Normal, Download::Reports);
    assert!(matches!(
        route(&test, &BoxConfig::Absent, false, boxes(&["cloud-1"])),
        Route::Macs(_)
    ));
}

#[test]
fn a_scheduler_that_lists_no_workers_leaves_the_rust_on_the_macs_and_says_why() {
    let test = invocation(Verb::Test, &["//a:b"], Priority::Normal, Download::Reports);
    let route = route(&test, &BoxConfig::Any, false, |_| {
        Err(Fail::Message("no answer".to_string()))
    });
    assert_eq!(
        route.line(),
        "builds bazel: Rust runs on the Macs (no answer)"
    );
}

#[test]
fn the_box_config_is_declared_by_a_line_that_starts_with_it() {
    assert_eq!(
        box_config("build --a\nbuild:box --//bazel/config:rust_exec=linux\n").unwrap(),
        BoxConfig::Any
    );
    assert_eq!(
        box_config("# build:box is not set\nbuild:check --x\n").unwrap(),
        BoxConfig::Absent
    );
}

#[test]
fn the_box_config_names_the_cpu_of_the_platform_it_selects() {
    assert_eq!(
        box_config(
            "build:box --//bazel/config:rust_exec=linux\nbuild:box --extra_execution_platforms=//bazel/platforms:linux_x86_64\n"
        )
        .unwrap(),
        BoxConfig::Cpu("x86_64".to_string())
    );
}

/// What `box_config` says of a `box` line with <flag>.
fn said_of_platform_flag(flag: &str) -> String {
    let said = box_config(&format!("build:box {flag}\n"))
        .unwrap_err()
        .text();
    assert!(said.contains(flag), "{said}");
    said
}

#[test]
fn a_platform_label_that_names_no_linux_cpu_fails_instead_of_taking_any_box() {
    said_of_platform_flag("--extra_execution_platforms=//bazel/platforms:builder");
}

#[test]
fn a_platform_flag_with_no_package_fails_instead_of_taking_any_box() {
    said_of_platform_flag("--extra_execution_platforms=linux_x86_64");
}

#[test]
fn a_platform_flag_with_a_space_fails_instead_of_taking_any_box() {
    said_of_platform_flag("--extra_execution_platforms");
}

#[test]
fn a_platform_label_with_an_empty_cpu_fails_instead_of_taking_any_box() {
    said_of_platform_flag("--extra_execution_platforms=//bazel/platforms:linux_");
}

/// A box of another cpu_arch than the platform the config selects takes none
/// of its actions, so the Rust stays on the Macs while only such a box runs.
#[test]
fn a_box_of_another_cpu_than_the_configs_platform_leaves_the_rust_on_the_macs() {
    let test = invocation(Verb::Test, &["//a:b"], Priority::Normal, Download::Reports);
    let config = BoxConfig::Cpu("x86_64".to_string());
    let asked = std::cell::RefCell::new(None);
    let route = route(&test, &config, false, |cpu| {
        *asked.borrow_mut() = cpu.map(str::to_string);
        Ok(Vec::new())
    });
    assert_eq!(asked.into_inner().as_deref(), Some("x86_64"));
    assert_eq!(
        route.line(),
        "builds bazel: Rust runs on the Macs (no cloud box with cpu_arch x86_64 is connected)"
    );
}

/// What builds does with <verb> and <args> for a repo that declares the
/// `box_exec` config and a `box` config for x86-64, with <names> connected.
fn routed_with_box_exec(verb: Verb, args: &[&str], names: &[&str]) -> Route {
    route(
        &invocation(verb, args, Priority::Normal, Download::Reports),
        &BoxConfig::Cpu("x86_64".to_string()),
        true,
        boxes(names),
    )
}

#[test]
fn a_build_runs_the_box_exec_configs_steps_on_a_connected_box() {
    let route = routed_with_box_exec(Verb::Build, &["//app:app"], &["cloud-1"]);
    assert_eq!(route, Route::Exec("cloud-1".to_string()));
    assert_eq!(route.config(), Some(BOX_EXEC_CONFIG));
}

#[test]
fn a_check_build_takes_the_box_config_and_not_box_exec() {
    assert_eq!(
        routed_with_box_exec(Verb::Build, &["--config=check", "//a:b"], &["cloud-1"]),
        Route::Box("cloud-1".to_string())
    );
}

#[test]
fn a_test_takes_the_box_config_and_not_box_exec() {
    assert_eq!(
        routed_with_box_exec(Verb::Test, &["//a:b"], &["cloud-1"]),
        Route::Box("cloud-1".to_string())
    );
}

/// What builds does with a plain build for a repo that declares the
/// `box_exec` config and <config>, with a box connected.
fn routed_with_box_exec_and(config: BoxConfig) -> Route {
    route(
        &invocation(
            Verb::Build,
            &["//app:app"],
            Priority::Normal,
            Download::Reports,
        ),
        &config,
        true,
        boxes(&["cloud-1"]),
    )
}

/// A box config that selects no platform leaves no box's cpu_arch known to
/// run the box_exec config's steps.
#[test]
fn a_build_runs_on_the_macs_when_the_box_config_names_no_platform() {
    assert!(matches!(
        routed_with_box_exec_and(BoxConfig::Any),
        Route::Macs(_)
    ));
}

#[test]
fn a_build_runs_on_the_macs_when_the_repo_declares_no_box_config() {
    assert!(matches!(
        routed_with_box_exec_and(BoxConfig::Absent),
        Route::Macs(_)
    ));
}

/// The config that a <verb> which sets `rust_exec` to `macos` takes, with a
/// box connected. A box config would still give its C steps to the box, whose
/// linker the Mac's compiler cannot run (`builds cloud-worker setup`'s build).
fn config_with_rust_on_the_macs(verb: Verb) -> Option<&'static str> {
    let args = [
        "--//bazel/config:rust_exec=macos",
        "//scripts/builds:builds",
    ];
    routed_with_box_exec(verb, &args, &["cloud-1"]).config()
}

#[test]
fn a_build_that_sets_rust_exec_to_macos_takes_no_box_config() {
    assert_eq!(config_with_rust_on_the_macs(Verb::Build), None);
}

#[test]
fn a_test_that_sets_rust_exec_to_macos_takes_no_box_config() {
    assert_eq!(config_with_rust_on_the_macs(Verb::Test), None);
}

/// Bazel gives a flag its last value, and the words after `--` are not flags.
#[test]
fn the_last_value_of_rust_exec_decides() {
    let linux = [
        "--//bazel/config:rust_exec=macos",
        "--//bazel/config:rust_exec=linux",
        "//a:b",
        "--",
        "--//bazel/config:rust_exec=macos",
    ];
    assert_eq!(
        routed_with_box_exec(Verb::Build, &linux, &["cloud-1"]),
        Route::Exec("cloud-1".to_string())
    );
}

/// `bazel run` starts its program on this Mac, which a tool that the box's
/// platform built could not run.
#[test]
fn a_run_takes_no_box_exec_config() {
    assert!(matches!(
        routed_with_box_exec(Verb::Run, &["//app:install"], &["cloud-1"]),
        Route::Macs(_)
    ));
}

#[test]
fn a_build_with_no_box_connected_runs_on_the_macs() {
    assert_eq!(
        routed_with_box_exec(Verb::Build, &["//app:app"], &[]).line(),
        "builds bazel: Rust runs on the Macs (no cloud box with cpu_arch x86_64 is connected)"
    );
}

#[test]
fn a_repo_declares_box_exec_with_a_line_that_starts_with_it() {
    let cpu = BoxConfig::Cpu("x86_64".to_string());
    assert!(box_exec_config("build:box --x\nbuild:box_exec --//a:b=linux\n", &cpu).unwrap());
    assert!(!box_exec_config("build:box --x\n# build:box_exec --y\n", &cpu).unwrap());
}

#[test]
fn a_box_exec_config_may_select_the_box_configs_platform() {
    assert!(
        box_exec_config(
            "build:box_exec --extra_execution_platforms=//p:linux_x86_64\n",
            &BoxConfig::Cpu("x86_64".to_string())
        )
        .unwrap()
    );
}

/// A box_exec config whose platform is another CPU's than the box config's
/// would send its steps to a box that cannot run them.
#[test]
fn a_box_exec_config_of_another_cpu_than_the_box_configs_fails() {
    let said = box_exec_config(
        "build:box_exec --extra_execution_platforms=//p:linux_arm64\n",
        &BoxConfig::Cpu("x86_64".to_string()),
    )
    .unwrap_err()
    .text();
    assert!(said.contains("linux_arm64"), "{said}");
}

/// With no platform in the box config, builds knows no box's cpu_arch, so a
/// box_exec config that names one gets no box, as the spec says.
#[test]
fn a_box_exec_config_with_a_platform_is_unused_when_the_box_config_names_none() {
    let rc = "build:box_exec --extra_execution_platforms=//p:linux_x86_64\n";
    assert!(!box_exec_config(rc, &BoxConfig::Any).unwrap());
    assert!(!box_exec_config(rc, &BoxConfig::Absent).unwrap());
}

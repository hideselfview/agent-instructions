use super::*;
use crate::claim::Claim;
use crate::daemon::core_jobs::{RunningItem, builder};
use crate::daemon::model::{Activity, ProcessPage};
use crate::health::{Holder, LaneQueue, LockHealth, Queued};
use crate::holder_run::StepTime;
use crate::lane::Lane;
use crate::side_git::{Commit, SideGit, SideRead};

fn checkout(name: &str, lane: Option<&'static str>, branch: Option<&str>) -> CheckoutPage {
    CheckoutPage {
        name: name.into(),
        path: format!("/d/bae-worktrees/{name}"),
        root: format!("/v/bae/{name}"),
        live: true,
        main: false,
        branch: branch.map(str::to_string),
        app_checkout: lane.is_some(),
        app_lane: lane.map(str::to_string),
        claim: None,
        git: Some(SideGit::Side(Ok(SideRead {
            head: Some(Commit {
                sha: "9e8d3d5".into(),
                full: "9e8d3d5".into(),
                time: 0,
                authored: 0,
                subject: String::new(),
            }),
            ahead: Vec::new(),
            main: "0".repeat(40),
            uncommitted: 0,
            last_write: None,
        }))),
        state: Some("free".to_string()),
        folders: Some(Vec::new()),
        total_kib: Some(18_000_000),
        activity: Activity::default(),
        words: Default::default(),
        landings: None,
        errors: Vec::new(),
    }
}

fn claimed(who: &str) -> Claim {
    Claim {
        who: who.into(),
        since: 1_790_000_000,
        note: None,
    }
}

fn lock(checkout: &str, minutes: i64, from: &str, running: &[&str]) -> LockHealth {
    LockHealth {
        repo: "bae".into(),
        lane: Lane::MAC,
        checkout: checkout.into(),
        path: "/v/bae/app.locks/x".into(),
        in_set: true,
        holder: Some(Holder {
            pid: 1,
            minutes,
            command: "builds lock".into(),
            running: running.iter().map(|r| r.to_string()).collect(),
            started_from: Some(from.into()),
            app_head: None,
            driver_running: true,
            run: None,
        }),
    }
}

/// <lock> with a holder that waited <waited> minutes for it, has built for
/// <building> minutes since, and runs <step> for its minutes.
fn running(mut lock: LockHealth, waited: i64, building: i64, step: (&str, i64)) -> LockHealth {
    lock.holder.as_mut().unwrap().run = Some(RunTimes {
        moved_at: 0,
        waited_minutes: waited,
        building_minutes: building,
        step: Some(StepTime {
            name: step.0.into(),
            minutes: step.1,
            waits: None,
        }),
    });
    lock
}

fn process(name: &str) -> ProcessPage {
    ProcessPage {
        pid: 1,
        started: 0,
        name: name.into(),
        cpu: Some(1.0),
        memory: 100,
    }
}

/// A page of the repo bae with <checkouts>, <locks> and the mac lane's
/// <queue>, and a record of each lane they name, in which builds added and
/// removed nothing.
fn repo(checkouts: Vec<CheckoutPage>, locks: Vec<LockHealth>, queue: Vec<Queued>) -> RepoPage {
    let lanes = [Lane::MAC, Lane::ANDROID]
        .into_iter()
        .map(|lane| crate::status::LaneJson {
            lane: lane.word().to_string(),
            app_checkouts: checkouts
                .iter()
                .filter(|c| c.app_lane.as_deref() == Some(lane.word()))
                .map(|c| c.name.clone())
                .chain(
                    locks
                        .iter()
                        .filter(|l| l.lane == lane)
                        .map(|l| l.checkout.clone()),
                )
                .collect(),
            app_locks: Vec::new(),
            added_by_builds: Vec::new(),
            removed_by_builds: Vec::new(),
            build_app: true,
        })
        .filter(|recorded| !recorded.app_checkouts.is_empty())
        .collect();
    RepoPage {
        name: "bae".into(),
        lanes,
        locks,
        queues: vec![LaneQueue {
            repo: "bae".into(),
            lane: Lane::MAC,
            queue,
        }],
        runs: Vec::new(),
        app_builds: Vec::new(),
        checkouts,
    }
}

fn queued(from: &str, command: &str) -> Queued {
    Queued {
        pid: 2,
        allowed: crate::lock::Where::Anywhere,
        minutes: 1,
        command: command.into(),
        started_from: Some(from.into()),
        commit: None,
    }
}

const SIDE_5: &str = "/d/bae-worktrees/side-5";

/// A page with no core ledger and no item that names a builder, with the
/// side worktrees the tests' locks start in.
fn quiet() -> Cores<'static> {
    static NONE: std::sync::LazyLock<(Running, std::collections::HashMap<String, String>)> =
        std::sync::LazyLock::new(|| {
            let folders = [2, 5, 6, 16]
                .map(|n| {
                    (
                        format!("bae/side-{n}"),
                        format!("/d/bae-worktrees/side-{n}"),
                    )
                })
                .into();
            (Running::new(), folders)
        });
    Cores {
        jobs: &[],
        running: &NONE.0,
        folders: &NONE.1,
    }
}

/// The items the lists say run: one in side-5, held by an agent.
fn running_in_side_5() -> Running {
    Running::from([(
        SIDE_5.to_string(),
        RunningItem {
            branch: "mac-alerts-branch".into(),
            agent: Some("e69a062e".into()),
        },
    )])
}

#[test]
fn a_holder_that_started_in_no_listed_checkout_fails_the_page() {
    let page = repo(
        vec![checkout("app-1", Some("mac"), None)],
        vec![running(
            lock("app-1", 32, "bae/side-99", &[]),
            25,
            7,
            ("macos-tests", 4),
        )],
        vec![],
    );
    let text = build(&page, &quiet()).unwrap_err().text();
    assert!(
        text.contains("bae/side-99"),
        "the error names the label: {text}"
    );
}

#[test]
fn a_lane_with_a_running_build_says_whose_it_is_and_what_runs() {
    let mut app = checkout("app-1", Some("mac"), None);
    app.activity = Activity {
        processes: vec![
            process("xcodebuild"),
            process("swift-frontend"),
            process("swift-frontend"),
        ],
        cpu: 210.0,
        memory: 6_000,
        started: Some(0),
    };
    let mut agent = checkout("side-5", None, Some("mac-alerts-branch"));
    agent.claim = Some(claimed("mac-alerts"));
    let mut waiting = checkout("side-9", None, Some("read-shape-apps-b2"));
    waiting.claim = Some(claimed("read-shape"));
    let page = repo(
        vec![app, agent, waiting],
        // The lock holder's process started 32 minutes ago. The holder waited
        // 25 minutes for the lock, ran `macos`, and started `macos-tests` 4
        // minutes ago.
        vec![running(
            lock("app-1", 32, "bae/side-5", &[]),
            25,
            7,
            ("macos-tests", 4),
        )],
        vec![
            queued("/d/bae-worktrees/side-9", "builds app-build"),
            queued("/d/bae-main", "builds build-app bae mac"),
        ],
    );
    // A build names the checkout it started from by its label, and the ledger
    // names the worktree by its folder. A cargo run of the same worktree is a
    // job of its own, not the step of the lane's build.
    let jobs = [
        CoreJob {
            what: "builds cargo test in /d/bae-worktrees/side-5".into(),
            worktree: Some(SIDE_5.into()),
            builder: Some(builder(&running_in_side_5(), SIDE_5)),
            step: Step::Running {
                host: "local".into(),
                cores: 2,
            },
        },
        CoreJob {
            what: "bae's app-1, step macos-tests".into(),
            worktree: Some(SIDE_5.into()),
            builder: Some(builder(&running_in_side_5(), SIDE_5)),
            step: Step::Waiting {
                hosts: vec!["m1".into()],
                cores: 4,
                minutes: 3,
            },
        },
    ];
    let running_items = running_in_side_5();
    let folders = std::collections::HashMap::from([("bae/side-5".to_string(), SIDE_5.to_string())]);
    let cores = Cores {
        jobs: &jobs,
        running: &running_items,
        folders: &folders,
    };
    let lanes = build(&page, &cores).unwrap();
    assert_eq!(lanes.len(), 1);
    let lane = &lanes[0].checkouts[0];
    assert_eq!(lane.checked_out, "detached at 9e8d3d5");
    assert_eq!(lane.disk_kib, Some(18_000_000));
    assert_eq!(
        lane.now,
        Now::Building {
            builder: Some(Box::new(builder(&running_items, SIDE_5))),
            step: Some(Box::new(Step::Waiting {
                hosts: vec!["m1".into()],
                cores: 4,
                minutes: 3,
            })),
            branch: None,
            run: Some(RunTimes {
                moved_at: 0,
                waited_minutes: 25,
                building_minutes: 7,
                step: Some(StepTime {
                    name: "macos-tests".into(),
                    minutes: 4,
                    waits: None,
                }),
            }),
            programs: vec![
                Program {
                    name: "xcodebuild".into(),
                    count: 1
                },
                Program {
                    name: "swift-frontend".into(),
                    count: 2
                },
            ],
            cpu: 210.0,
            memory: 6_000,
        }
    );
    let waiting: Vec<(&str, Option<&str>)> = lanes[0]
        .waiting
        .iter()
        .map(|w| (w.branch.as_str(), w.worktree.as_deref()))
        .collect();
    assert_eq!(
        waiting,
        vec![
            ("read-shape-apps-b2", Some("side-9")),
            ("bae-main", Some("bae-main"))
        ]
    );
    assert_eq!(lanes[0].waiting[0].minutes, 1);
}

#[test]
fn a_lock_only_leftover_processes_hold_is_stuck_and_a_running_build_is_not() {
    let mut leftover = lock(
        "app-13",
        37 * 60,
        "/d/bae-worktrees/side-2",
        &["/usr/bin/adb -L tcp:5037"],
    );
    leftover.holder.as_mut().unwrap().driver_running = false;
    let stuck = repo(
        vec![checkout("app-13", Some("mac"), None)],
        vec![leftover],
        Vec::new(),
    );
    assert_eq!(
        build(&stuck, &quiet()).unwrap()[0].checkouts[0].now,
        Now::Stuck {
            minutes: 37 * 60,
            running: vec!["adb -L tcp:5037".into()]
        }
    );
    // A build that holds the lock with its driver running is building, even
    // when no build program has started yet and however long it has held it.
    let building = repo(
        vec![checkout("app-13", Some("mac"), None)],
        vec![lock("app-13", 37 * 60, "bae/side-2", &[])],
        Vec::new(),
    );
    assert!(matches!(
        build(&building, &quiet()).unwrap()[0].checkouts[0].now,
        Now::Building { .. }
    ));
}

#[test]
fn a_free_lock_is_idle_and_the_mac_lane_comes_first() {
    let mut android = checkout("app-13", Some("android"), Some("android-branch"));
    android.git = None;
    let mac = checkout("app-1", Some("mac"), None);
    let page = repo(vec![android, mac], Vec::new(), Vec::new());
    let lanes = build(&page, &quiet()).unwrap();
    assert_eq!(
        lanes.iter().map(|l| l.lane.as_str()).collect::<Vec<_>>(),
        vec!["mac", "android"]
    );
    assert_eq!(lanes[0].checkouts[0].now, Now::Idle);
    assert_eq!(lanes[1].checkouts[0].checked_out, "android-branch");
}

/// The wait of a build as `build_for` words it, ignoring a queued build's
/// place, which its own test checks.
fn app_build(lane: Lane, running: bool, how: &str) -> (Lane, bool, String) {
    (lane, running, how.to_string())
}

fn flat(wait: Option<ItemWait>) -> Option<(Lane, bool, String)> {
    match wait? {
        ItemWait::AppBuild {
            lane, running, how, ..
        } => Some((lane, running, how)),
        other => panic!("not an app build: {other:?}"),
    }
}

fn how_of(wait: Option<ItemWait>) -> String {
    flat(wait).unwrap().2
}

fn branch_built_by(command: &str) -> Option<String> {
    let mut app = checkout("app-1", Some("mac"), Some("mac-components-shots"));
    app.activity.processes = vec![process("xcodebuild")];
    let mut held = lock("app-1", 3, "bae/side-5", &[]);
    held.holder.as_mut().unwrap().command = command.into();
    match build(&repo(vec![app], vec![held], vec![]), &quiet())
        .unwrap()
        .remove(0)
        .checkouts
        .remove(0)
        .now
    {
        Now::Building { branch, .. } => branch,
        other => panic!("not building: {other:?}"),
    }
}

#[test]
fn a_lane_names_the_branch_of_the_build_that_runs_not_the_one_checked_out_before() {
    assert_eq!(
        branch_built_by("/Users/dima/.local/bin/builds app-build bae reads-import-count macos"),
        Some("reads-import-count".into())
    );
    assert_eq!(
        branch_built_by("builds app-build bae reads-import-count --test mac Foo"),
        Some("reads-import-count".into())
    );
    assert_eq!(
        branch_built_by("builds build-app bae mac v1.2"),
        Some("v1.2".into())
    );
    assert_eq!(
        branch_built_by("builds build-app bae mac"),
        Some("origin/main".into())
    );
    assert_eq!(branch_built_by("builds lock bae"), None);
}

#[test]
fn a_branch_with_a_running_or_queued_app_build_is_found_in_its_lane() {
    let mut held = running(lock("app-1", 31, "bae/side-5", &[]), 25, 6, ("macos", 4));
    held.holder.as_mut().unwrap().command = "builds app-build bae mac-alerts macos".into();
    let page = repo(
        vec![checkout("app-1", Some("mac"), None)],
        vec![held],
        vec![
            queued(
                "/d/bae-worktrees/side-9",
                "builds app-build bae other macos",
            ),
            queued(
                "/d/bae-worktrees/side-4",
                "builds app-build bae reads-import-count",
            ),
        ],
    );
    assert_eq!(
        flat(build_for(&page.locks, &page.queues, "mac-alerts")),
        Some(app_build(
            Lane::MAC,
            true,
            "builds in app-1 for 6 minutes after waiting 25 minutes, running macos for 4 minutes, asked for macos"
        ))
    );
    assert_eq!(
        flat(build_for(&page.locks, &page.queues, "reads-import-count")),
        Some(app_build(
            Lane::MAC,
            false,
            "place 2 in the queue, waiting 1 minute, asked for every step"
        ))
    );
    assert_eq!(build_for(&page.locks, &page.queues, "no-build"), None);
}

/// The mac lane's queue as the live one holds it: a ticket file named
/// PID-N per waiter and an `order` file, two locks held, the lane's builds
/// running as `app-build <repo> --lane mac <branch> <steps>...`.
#[test]
fn the_lanes_real_queue_and_command_lines_name_each_waiting_branch() {
    use crate::lane::Lane;
    use crate::queue::Queue;
    let scratch = crate::testing::Scratch::new("app-builds-real-queue");
    let dir = scratch.dir.join(Lane::MAC.queue_dir_name());
    std::fs::create_dir_all(&dir).unwrap();
    // Each ticket is locked by its build, as a live waiter's is.
    let _tickets: Vec<_> = ["10239-1", "26684-1", "29988-1", "31898-1", "59768-1"]
        .into_iter()
        .map(|ticket| {
            crate::flock::try_lock_creating(&dir.join(ticket), libc::LOCK_EX)
                .unwrap()
                .unwrap()
        })
        .collect();
    std::fs::write(
        dir.join("order"),
        "31898-1\n59768-1\n26684-1\n29988-1\n10239-1\n",
    )
    .unwrap();
    std::fs::write(
        scratch.dir.join(Lane::MAC.checkouts_file_name()),
        "app-1\napp-14\n",
    )
    .unwrap();
    // The first two tickets are the builds that hold the two locks.
    let locks = scratch.dir.join(Lane::MAC.locks_dir_name());
    std::fs::create_dir_all(&locks).unwrap();
    let _held: Vec<_> = [("app-1", 31898), ("app-14", 59768)]
        .into_iter()
        .map(|(checkout, pid)| {
            let lock = crate::flock::try_lock_creating(&locks.join(checkout), libc::LOCK_EX)
                .unwrap()
                .unwrap();
            crate::holder_run::HolderRun {
                pid,
                joined_at: 0,
                waited_ms: 0,
                step: None,
            }
            .write(&crate::places::run_file_in(&locks, checkout))
            .unwrap();
            lock
        })
        .collect();
    let line = |branch: &str, tail: &str| {
        format!("/Users/dima/.local/bin/builds app-build bae --lane mac {branch} {tail}")
    };
    let commands = [
        (
            26684,
            line(
                "mac-alerts",
                "macos macos-tests --shots mac mac.errors.alert",
            ),
        ),
        (
            29988,
            line(
                "reads-import-count",
                "macos macos-tests --test mac PaginatedListTests --test mac ImportSelectionTests",
            ),
        ),
        (
            10239,
            line(
                "reads-storage",
                "macos macos-tests --test mac StorageManagerStoreTests",
            ),
        ),
    ];
    let waiting = Queue::in_repo_dir(&scratch.dir, scratch.dir.join("sessions"), Lane::MAC)
        .waiting()
        .unwrap();
    assert_eq!(
        waiting.iter().map(|(pid, _)| *pid).collect::<Vec<_>>(),
        [26684, 29988, 10239]
    );
    let queue: Vec<Queued> = waiting
        .iter()
        .map(|(pid, allowed)| Queued {
            pid: *pid,
            allowed: allowed.clone(),
            minutes: 20,
            command: commands.iter().find(|(p, _)| p == pid).unwrap().1.clone(),
            started_from: None,
            commit: None,
        })
        .collect();
    let mut held = lock("app-1", 27, "bae/side-16", &[]);
    held.holder.as_mut().unwrap().command = line("reads-auto-picks", "macos macos-tests");
    let page = repo(
        vec![checkout("app-1", Some("mac"), None)],
        vec![held],
        queue,
    );
    assert_eq!(
        flat(build_for(&page.locks, &page.queues, "mac-alerts")),
        Some(app_build(
            Lane::MAC,
            false,
            "place 1 in the queue, waiting 20 minutes, asked for macos macos-tests"
        ))
    );
    assert_eq!(
        how_of(build_for(&page.locks, &page.queues, "reads-import-count")),
        "place 2 in the queue, waiting 20 minutes, asked for macos macos-tests"
    );
    assert_eq!(
        how_of(build_for(&page.locks, &page.queues, "reads-storage")),
        "place 3 in the queue, waiting 20 minutes, asked for macos macos-tests"
    );
    // The lock holder has no run record, so the build's line shows no times.
    assert_eq!(
        flat(build_for(&page.locks, &page.queues, "reads-auto-picks")),
        Some(app_build(
            Lane::MAC,
            true,
            "builds in app-1, asked for macos macos-tests"
        ))
    );
    assert_eq!(
        branch_of(&line("mac-alerts", "macos")),
        Some("mac-alerts".into())
    );
}

#[test]
fn a_queued_build_knows_its_place_the_queues_length_and_what_it_asked() {
    let page = repo(
        vec![checkout("app-1", Some("mac"), None)],
        Vec::new(),
        vec![
            queued(
                "/d/bae-worktrees/side-9",
                "builds app-build bae other macos",
            ),
            Queued {
                minutes: 8,
                ..queued(
                    "/d/bae-worktrees/side-4",
                    "builds app-build bae --lane mac mine macos macos-tests",
                )
            },
            queued("/d/bae-worktrees/side-5", "builds app-build bae third"),
        ],
    );
    let Some(ItemWait::AppBuild {
        running: false,
        queued: Some(queued),
        ..
    }) = build_for(&page.locks, &page.queues, "mine")
    else {
        panic!("not a queued build");
    };
    assert_eq!((queued.place, queued.of), (2, 3));
    assert_eq!(
        queued.line,
        "Its agent asked 8m ago to run macos macos-tests."
    );
    assert_eq!(queued.steps.as_deref(), Some("macos macos-tests"));
    let Some(ItemWait::AppBuild {
        queued: Some(every),
        ..
    }) = build_for(&page.locks, &page.queues, "third")
    else {
        panic!("not a queued build");
    };
    assert_eq!(every.line, "Its agent asked 1m ago to run every step.");
    assert_eq!(every.steps, None);
}

#[test]
fn a_lane_has_a_row_for_each_checkout_here_and_for_each_on_another_mac() {
    let mut remote = lock(
        "m1:mac-1",
        4,
        "/d/bae-worktrees/side-5",
        &["/usr/bin/xcodebuild -x"],
    );
    remote.holder.as_mut().unwrap().app_head = Some("abcdef0123456789".into());
    let page = repo(
        vec![
            checkout("app-14", Some("mac"), None),
            checkout("app-1", Some("mac"), None),
        ],
        vec![remote, lock("app-1", 6, "bae/side-5", &[])],
        Vec::new(),
    );
    let lanes = build(&page, &quiet()).unwrap();
    assert_eq!(lanes.len(), 1);
    let rows: Vec<(&str, bool)> = lanes[0]
        .checkouts
        .iter()
        .map(|c| (c.checkout.as_str(), c.remote))
        .collect();
    assert_eq!(
        rows,
        vec![("app-1", false), ("app-14", false), ("m1:mac-1", true)]
    );
    let m1 = &lanes[0].checkouts[2];
    assert_eq!(m1.disk_kib, None);
    assert_eq!(m1.checked_out, "detached at abcdef0");
    assert!(matches!(&m1.now, Now::Building { programs, .. } if programs[0].name == "xcodebuild"));
    assert_eq!(lanes[0].checkouts[1].now, Now::Idle);
}

#[test]
fn a_checkout_builds_added_says_why_and_the_lane_lists_what_builds_removed() {
    let mut page = repo(
        Vec::new(),
        vec![
            lock("m1:mac-1", 4, "bae/side-5", &[]),
            lock("m1:builds-mac-1", 2, "bae/side-6", &[]),
        ],
        Vec::new(),
    );
    let change = |checkout: &str, why: &str| crate::status::LaneChange {
        checkout: checkout.into(),
        at: 1_763_337_600,
        why: why.into(),
    };
    page.lanes = vec![crate::status::LaneJson {
        lane: "mac".to_string(),
        app_checkouts: vec!["m1:mac-1".into(), "m1:builds-mac-1".into()],
        app_locks: Vec::new(),
        added_by_builds: vec![change("m1:builds-mac-1", "2 builds waited")],
        removed_by_builds: vec![change("m1:builds-mac-2", "no build used it for 61 minutes")],
        build_app: true,
    }];
    let lanes = build(&page, &quiet()).unwrap();
    let added: Vec<Option<&str>> = lanes[0]
        .checkouts
        .iter()
        .map(|c| c.added_by_builds.as_ref().map(|added| added.why.as_str()))
        .collect();
    assert_eq!(added, vec![None, Some("2 builds waited")]);
    assert_eq!(lanes[0].removed_by_builds[0].checkout, "m1:builds-mac-2");
}

#[test]
fn a_lane_with_checkouts_and_no_record_fails_the_page() {
    let mut page = repo(
        Vec::new(),
        vec![lock("m1:mac-1", 4, "bae/side-5", &[])],
        Vec::new(),
    );
    page.lanes.clear();
    let Err(error) = build(&page, &quiet()) else {
        panic!("the page has no record of the mac lane");
    };
    let text = error.text();
    assert!(text.contains("no record of that lane"), "{text}");
}

use super::*;

fn measure(text: &str, far: bool) -> Measure {
    Measure {
        identity: text.to_string(),
        text: text.to_string(),
        far,
    }
}

fn section(title: &str, measures: Vec<Measure>) -> Section {
    Section {
        title: title.to_string(),
        measures,
    }
}

fn outcomes() -> Outcomes {
    Outcomes::new(
        &[
            section(
                "bae",
                vec![
                    measure("    side-3: no write for 3h00m; usual gap 12m", true),
                    measure("    side-3: no commit for 5m; usual gap 12m", false),
                ],
            ),
            section(
                "app lanes",
                vec![measure("bae mac: 13 builds waiting; usual 1", true)],
            ),
            section(
                "bae",
                vec![measure(
                    "items landed: 0 this hour (usual 2), 3 today (usual 9)",
                    true,
                )],
            ),
        ],
        vec!["bae: 2 in flight, 13 builds waiting".to_string()],
        1_800_000_000,
        vec!["bae: nothing landed".to_string()],
    )
}

#[test]
fn only_the_far_measures_print_then_one_line_for_now_and_one_for_since() {
    assert_eq!(
        outcomes().lines(),
        [
            "far from usual: bae: side-3: no write for 3h00m; usual gap 12m",
            "far from usual: app lanes: bae mac: 13 builds waiting; usual 1",
            "far from usual: bae: items landed: 0 this hour (usual 2), 3 today (usual 9)",
            "now: bae: 2 in flight, 13 builds waiting",
            "since the last check: bae: nothing landed",
        ]
    );
}

#[test]
fn a_measure_at_its_usual_value_prints_nothing() {
    let usual = Outcomes::new(
        &[section(
            "bae",
            vec![measure("    side-3: no write for 1m; usual gap 12m", false)],
        )],
        Vec::new(),
        0,
        Vec::new(),
    );
    assert_eq!(usual.lines(), Vec::<String>::new());
}

#[test]
fn the_report_survives_the_json_the_command_prints() {
    let json = serde_json::to_string(&outcomes()).unwrap();
    assert_eq!(serde_json::from_str::<Outcomes>(&json).unwrap(), outcomes());
}

fn quiet_health(now: i64) -> Health {
    use crate::health::{LeftBehind, Machine, SccacheHealth, SccacheServer, assess};
    use crate::places::DiskSpace;
    assess(
        now,
        DiskSpace {
            free_kib: 100 << 20,
            floor_kib: 30 << 20,
            hard_floor_kib: 10 << 20,
        },
        Machine {
            at: now,
            load: [1.0; 3],
            cores: 8,
            builds: Vec::new(),
            remote_runs: Vec::new(),
            app_builds: Vec::new(),
            landings: Vec::new(),
            design_runs: Vec::new(),
            unread: Vec::new(),
            commits: Default::default(),
            sccache: SccacheHealth {
                server: SccacheServer::Read {
                    executed: 1,
                    compared: None,
                },
                waiting: Vec::new(),
            },
            shells: Default::default(),
            agents: Vec::new(),
            claude_sessions: Vec::new(),
            paused: None,
            locks: Vec::new(),
            queues: Vec::new(),
        },
        &[],
        Vec::new(),
        LeftBehind::default(),
        Vec::new(),
    )
}

/// A store with an open question, a failed landing and a host with normal
/// memory gives one line for now and one for since the last check, and no far
/// line: each measure is at its usual value.
#[test]
fn a_store_at_its_usual_values_prints_its_two_lines_and_no_far_line() {
    use crate::lists::fixtures::{NOON, make_store, question, stamp};
    let scratch = crate::testing::Scratch::new("health-views");
    let places = scratch.places();
    let store = make_store(&places, &["bae"]);
    let now = NOON + 3 * 3600;
    store
        .write(&stamp(NOON), "ask", |db| {
            question(db);
            Ok(())
        })
        .unwrap();
    crate::land_run::record(
        &store.database(),
        &crate::land_run::LandRun {
            project: "demo".into(),
            started_at: now - 300,
            repo: "bae".into(),
            worktree: "/d/bae-worktrees/side-2".into(),
            branch: Some("fix".into()),
            by: "agent A".into(),
            ms: 1_000,
            landed: false,
            items: Vec::new(),
            commits: Vec::new(),
            steps: vec![crate::land_run::Step {
                kind: crate::land_run::StepKind::Push,
                started_at: now - 300,
                ms: 10,
            }],
        },
    )
    .unwrap();
    let mut db = crate::db::open(&store.database(), crate::db::Make::Never).unwrap();
    crate::host_sample::record(
        &mut db,
        now - 60,
        &[crate::host_sample::Sample {
            host: "m1".into(),
            cores: 10,
            load_1: 5.0,
            cpu_used: Some(10),
            memory: crate::host_memory::Pressure::Normal,
        }],
    )
    .unwrap();
    drop(db);
    let loaded = Ok(crate::lists::store::load_stores(std::slice::from_ref(
        &store,
    )));
    let mut health = quiet_health(now);
    health.queues.push(crate::health::LaneQueue {
        repo: "bae".into(),
        lane: crate::lane::Lane::MAC,
        queue: ["a", "b"]
            .iter()
            .enumerate()
            .map(|(pid, command)| crate::health::Queued {
                pid: pid as i32,
                allowed: crate::lock::Where::Anywhere,
                minutes: 1,
                command: command.to_string(),
                started_from: None,
                commit: None,
            })
            .collect(),
    });
    let outcomes = read(&places, &loaded, &[store], &health, Some(now - 600), now).unwrap();
    assert_eq!(
        outcomes.lines(),
        [
            "now: demo: 0 in flight, 2 builds waiting, 1 question wait on you, 0 landed this hour (usual 0)",
            "since the last check: demo: nothing landed; failed: 1 landing, 0 app builds, 0 test runs",
        ]
    );
    assert_eq!(outcomes.since_from, now - 600);
}

/// A host under memory pressure is a far line.
#[test]
fn a_host_under_memory_pressure_prints_a_far_line() {
    use crate::lists::fixtures::{NOON, make_store};
    let scratch = crate::testing::Scratch::new("health-far-memory");
    let places = scratch.places();
    let store = make_store(&places, &["bae"]);
    let now = NOON + 3 * 3600;
    let mut db = crate::db::open(&store.database(), crate::db::Make::Never).unwrap();
    crate::host_sample::record(
        &mut db,
        now - 60,
        &[crate::host_sample::Sample {
            host: "m1".into(),
            cores: 10,
            load_1: 5.0,
            cpu_used: Some(10),
            memory: crate::host_memory::Pressure::Warning,
        }],
    )
    .unwrap();
    drop(db);
    let loaded = Ok(crate::lists::store::load_stores(std::slice::from_ref(
        &store,
    )));
    let outcomes = read(&places, &loaded, &[store], &quiet_health(now), None, now).unwrap();
    assert_eq!(
        outcomes.far,
        [FarLine {
            identity: "hosts: m1: memory pressure warning".to_string(),
            text: "hosts: m1: memory pressure warning; usual normal".to_string(),
        }]
    );
}

/// Each host's load is set against that host's own usual, so the laptop far
/// over its usual is a far line and m1 at its usual is none.
#[test]
fn each_hosts_load_is_set_against_its_own_usual() {
    let now = 1_800_000_000;
    let clock = Clock {
        now,
        midnight: now - 3 * 3600,
        history_from: now - 10 * crate::text::DAY,
    };
    let mut rows = Vec::new();
    for back in 1..=9 {
        let at = now - back * crate::text::DAY - 60;
        rows.push(("local".to_string(), at, 1_000));
        rows.push(("m1".to_string(), at, 500));
    }
    rows.push(("local".to_string(), now - 60, 4_000));
    rows.push(("m1".to_string(), now - 60, 500));
    let measures = host_load_measures(&rows, clock);
    let far: Vec<&str> = measures
        .iter()
        .filter(|measure| measure.far)
        .map(|measure| measure.text.as_str())
        .collect();
    assert_eq!(
        far,
        ["local: load for each core: 4.00 this hour (usual 1.00), 4.00 today (usual 1.00)"]
    );
    assert_eq!(measures.len(), 2);
}

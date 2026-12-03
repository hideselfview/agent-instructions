use super::*;

fn measure(text: &str, far: bool) -> Measure {
    Measure {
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
        vec![
            section(
                "bae",
                vec![measure(
                    "    side-3: no write for 3h00m; usual gap 12m",
                    true,
                )],
            ),
            section(
                "app lanes",
                vec![measure("bae mac: 13 builds waiting; usual 1", true)],
            ),
        ],
        1_800_000_000,
        vec![section("bae", vec![measure("items landed: none", false)])],
        vec![section(
            "bae",
            vec![measure(
                "items landed: 0 this hour (usual 2), 3 today (usual 9)",
                true,
            )],
        )],
    )
}

#[test]
fn the_far_measures_come_first_then_now_since_and_rates_in_a_fixed_order() {
    assert_eq!(
        outcomes().lines(),
        [
            "far from usual:",
            "    bae: side-3: no write for 3h00m; usual gap 12m",
            "    app lanes: bae mac: 13 builds waiting; usual 1",
            "    bae: items landed: 0 this hour (usual 2), 3 today (usual 9)",
            "now:",
            "  bae:",
            "        side-3: no write for 3h00m; usual gap 12m",
            "  app lanes:",
            "    bae mac: 13 builds waiting; usual 1",
            "since the last check:",
            "  bae:",
            "    items landed: none",
            "rates:",
            "  bae:",
            "    items landed: 0 this hour (usual 2), 3 today (usual 9)",
        ]
    );
}

#[test]
fn nothing_far_says_so() {
    let quiet = Outcomes::new(Vec::new(), 0, Vec::new(), Vec::new());
    assert_eq!(
        quiet.lines(),
        [
            "far from usual: nothing",
            "now:",
            "since the last check:",
            "rates:"
        ]
    );
}

#[test]
fn the_views_survive_the_json_the_daemon_sends() {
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
            reserved_cores: vec!["m1: 4 of 10 cores reserved".to_string()],
            locks: Vec::new(),
            queues: Vec::new(),
        },
        &[],
        Vec::new(),
        LeftBehind::default(),
        Vec::new(),
    )
}

/// A store with an open question, a failed landing and a host under memory
/// pressure gives each view its line.
#[test]
fn the_views_read_a_stores_records_into_each_view() {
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
            memory: crate::host_memory::Pressure::Warning,
        }],
    )
    .unwrap();
    drop(db);
    let loaded = Ok(crate::lists::store::load_stores(std::slice::from_ref(
        &store,
    )));
    let health = quiet_health(now);
    let outcomes = read(&places, &loaded, &[store], &health, Some(now - 600), now).unwrap();
    let lines = outcomes.lines();
    let has = |text: &str| lines.iter().any(|line| line.contains(text));
    assert!(
        has("the stack: 1 question wait on you, the oldest for 2h59m"),
        "{lines:#?}"
    );
    assert!(
        has("landings failed: 1 (fix stopped at push)"),
        "{lines:#?}"
    );
    assert!(has("m1: 4 of 10 cores reserved"), "{lines:#?}");
    assert!(
        has("m1: memory pressure warning; usual normal"),
        "{lines:#?}"
    );
    assert!(
        outcomes
            .far
            .contains(&"hosts: m1: memory pressure warning; usual normal".to_string()),
        "{:#?}",
        outcomes.far
    );
    assert_eq!(outcomes.since_from, now - 600);
}

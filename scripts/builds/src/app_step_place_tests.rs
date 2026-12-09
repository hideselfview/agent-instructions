use super::*;

/// A store with the step tables, and runs of the step <step> recorded as
/// (checkout, host, seconds) in order.
fn store(
    scratch: &crate::testing::Scratch,
    step: &str,
    runs: &[(&str, &str, i64)],
) -> std::path::PathBuf {
    let path = scratch.dir.join("builds.sqlite");
    let conn = Connection::open(&path).unwrap();
    conn.execute_batch(
        "CREATE TABLE app_build_runs (id INTEGER PRIMARY KEY, checkout TEXT NOT NULL);
         CREATE TABLE app_build_steps (run_id INTEGER, position INTEGER, name TEXT, started_at INTEGER, wall_ms INTEGER, result TEXT);
         CREATE TABLE app_build_step_usage (run_id INTEGER, position INTEGER, host TEXT);",
    )
    .unwrap();
    for (at, (checkout, host, seconds)) in runs.iter().enumerate() {
        let id = at as i64 + 1;
        conn.execute(
            "INSERT INTO app_build_runs VALUES (?1, ?2)",
            params![id, checkout],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO app_build_steps VALUES (?1, 0, ?2, ?3, ?4, 'passed')",
            params![id, step, 1_790_000_000 + id, seconds * 1000],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO app_build_step_usage VALUES (?1, 0, ?2)",
            params![id, host],
        )
        .unwrap();
    }
    path
}

/// A tree's first run of a step less a run after it gives the cold time.
#[test]
fn a_cold_tree_adds_the_first_runs_time_over_a_warm_runs() {
    let scratch = crate::testing::Scratch::new("step-cold");
    let path = store(
        &scratch,
        "bridge",
        &[
            ("a", "local", 600),
            ("a", "local", 200),
            ("b", "m1", 400),
            ("b", "m1", 100),
        ],
    );
    let conn = Connection::open(&path).unwrap();
    assert_eq!(
        cold_extra(&conn, "bridge", &path).unwrap(),
        Duration::from_secs(350)
    );
}

/// A tree that ran the step lately is warm for it, whether its build was in
/// the tree or the step came to it from a build on another Mac; another tree
/// on the same Mac is not.
#[test]
fn a_tree_that_ran_the_step_lately_is_warm() {
    let scratch = crate::testing::Scratch::new("step-warm");
    let path = store(
        &scratch,
        "bridge",
        &[("m1:remote-side-1", "m1", 600), ("side-2", "m1", 200)],
    );
    let conn = Connection::open(&path).unwrap();
    let tree = |checkout: &str, away_of: &str| Tree {
        checkout: checkout.to_string(),
        away_of: away_of.to_string(),
        host: "m1".to_string(),
    };
    assert!(
        ran_lately(
            &conn,
            "bridge",
            &tree("m1:remote-side-1", "side-1"),
            0,
            &path
        )
        .unwrap()
    );
    assert!(
        ran_lately(
            &conn,
            "bridge",
            &tree("m1:remote-side-2", "side-2"),
            0,
            &path
        )
        .unwrap()
    );
    assert!(
        !ran_lately(
            &conn,
            "bridge",
            &tree("m1:remote-side-3", "side-3"),
            0,
            &path
        )
        .unwrap()
    );
}

/// The copy of the outputs counts at the link's rate.
#[test]
fn the_outputs_copy_counts_at_the_links_rate() {
    assert_eq!(
        away_extra(
            None,
            (
                "bridge",
                &Tree {
                    checkout: "m1:remote-side-1".to_string(),
                    away_of: "side-1".to_string(),
                    host: "m1".to_string(),
                }
            ),
            Some(1_600_000_000)
        )
        .unwrap(),
        crate::token_place::Extra(Duration::from_secs(2))
    );
}

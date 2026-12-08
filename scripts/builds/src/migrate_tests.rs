use super::*;
use crate::db::DATABASE;
use crate::testing::Scratch;

/// A store in <dir> with <schema>, stamped <stamp>.
fn store_at(dir: &std::path::Path, schema: &str, stamp: i64) -> std::path::PathBuf {
    std::fs::create_dir_all(dir).unwrap();
    let path = dir.join(DATABASE);
    let conn = Connection::open(&path).unwrap();
    conn.execute_batch(schema).unwrap();
    conn.pragma_update(None, "user_version", stamp).unwrap();
    path
}

/// A store in <dir> from before the step usage tables, with <schema>,
/// stamped <stamp>, and a table of each step's peak memory and a column of
/// each step's CPU time, which every such store has.
fn store_with_step_peaks(dir: &std::path::Path, schema: &str, stamp: i64) -> std::path::PathBuf {
    let path = store_at(dir, schema, stamp);
    Connection::open(&path)
        .unwrap()
        .execute_batch(
            "CREATE TABLE app_build_step_peaks (run_id INTEGER); ALTER TABLE app_build_steps ADD COLUMN cpu_ms INTEGER",
        )
        .unwrap();
    path
}

/// A store from before the index of the calls that kept a finding open.
pub fn store_before_kept_open_finding(dir: &std::path::Path) -> std::path::PathBuf {
    store_with_step_peaks(
        dir,
        &db::schema_before_kept_open_finding(),
        BEFORE_KEPT_OPEN_FINDING_STAMP,
    )
}

fn has_index(conn: &Connection) -> bool {
    conn.query_row(
        "SELECT COUNT(*) FROM sqlite_schema WHERE name = 'review_kept_open_finding'",
        [],
        |r| r.get::<_, i64>(0),
    )
    .unwrap()
        > 0
}

/// A store whose stamp no move knows is refused with its stamp and left as it
/// was.
#[test]
fn a_store_with_a_stamp_no_move_knows_is_refused_and_left_as_it_was() {
    let scratch = Scratch::new("move-unknown");
    let places = scratch.places();
    let path = store_before_kept_open_finding(&places.lists.join("bae"));
    Connection::open(&path)
        .unwrap()
        .pragma_update(None, "user_version", 882_817_755)
        .unwrap();
    let refused = migrate_stores(&places).unwrap_err().text();
    assert!(
        refused.contains("stamp 882817755") && refused.contains("does not know"),
        "{refused}"
    );
    let conn = Connection::open(&path).unwrap();
    assert_eq!(
        (has_index(&conn), db::stamp_of(&conn, &path).unwrap()),
        (false, 882_817_755)
    );
}

#[test]
fn a_move_that_would_not_equal_a_fresh_schema_rolls_back() {
    let scratch = Scratch::new("move-drift");
    let places = scratch.places();
    let path = store_before_kept_open_finding(&places.lists.join("bae"));
    Connection::open(&path)
        .unwrap()
        .execute_batch("DROP INDEX idx_hook_runs_started")
        .unwrap();
    let refused = migrate_stores(&places).unwrap_err().text();
    assert!(
        refused.contains("not the one this builds makes"),
        "{refused}"
    );
    let conn = Connection::open(&path).unwrap();
    assert_eq!(
        (has_index(&conn), db::stamp_of(&conn, &path).unwrap()),
        (false, BEFORE_KEPT_OPEN_FINDING_STAMP)
    );
}

/// A store from before builds indexed the calls that kept a finding open gets
/// the index and equals a fresh schema.
#[test]
fn a_store_from_before_the_kept_open_finding_index_gets_it() {
    let scratch = Scratch::new("move-kept-open-finding");
    let places = scratch.places();
    let path = store_before_kept_open_finding(&places.lists.join("bae"));
    migrate_stores(&places).unwrap();
    let conn = db::open(&path, db::Make::Never).unwrap();
    assert_eq!(
        db::schema_rows(&conn).unwrap(),
        db::schema_rows(&db::memory()).unwrap()
    );
    assert!(has_index(&conn));
}

/// A store from before builds stopped recording each step's peak memory loses
/// that table and equals a fresh schema.
#[test]
fn a_store_from_before_no_step_peaks_loses_the_table() {
    let scratch = Scratch::new("move-no-step-peaks");
    let places = scratch.places();
    let path = store_with_step_peaks(
        &places.lists.join("bae"),
        &db::schema_before_step_usage(),
        BEFORE_NO_STEP_PEAKS_STAMP,
    );
    migrate_stores(&places).unwrap();
    let conn = db::open(&path, db::Make::Never).unwrap();
    assert_eq!(
        db::schema_rows(&conn).unwrap(),
        db::schema_rows(&db::memory()).unwrap()
    );
}

/// A store from before builds recorded what each app build step used gains
/// the step usage tables and equals a fresh schema.
#[test]
fn a_store_from_before_step_usage_gains_its_tables() {
    let scratch = Scratch::new("move-step-usage");
    let places = scratch.places();
    let path = store_at(
        &places.lists.join("bae"),
        &db::schema_before_step_usage(),
        BEFORE_STEP_USAGE_STAMP,
    );
    migrate_stores(&places).unwrap();
    let conn = db::open(&path, db::Make::Never).unwrap();
    assert_eq!(
        db::schema_rows(&conn).unwrap(),
        db::schema_rows(&db::memory()).unwrap()
    );
}

/// A store from before builds recorded the project's coordinator gains the
/// coordinator's table and equals a fresh schema.
#[test]
fn a_store_from_before_the_coordinator_gains_its_table() {
    let scratch = Scratch::new("move-coordinator");
    let places = scratch.places();
    let path = store_at(
        &places.lists.join("bae"),
        &db::schema_before_coordinator(),
        BEFORE_COORDINATOR_STAMP,
    );
    migrate_stores(&places).unwrap();
    let conn = db::open(&path, db::Make::Never).unwrap();
    assert_eq!(
        db::schema_rows(&conn).unwrap(),
        db::schema_rows(&db::memory()).unwrap()
    );
}

/// A store from before builds recorded the branches over the review's limit
/// gains their table and equals a fresh schema.
#[test]
fn a_store_from_before_the_review_limit_gains_its_table() {
    let scratch = Scratch::new("move-over-cap");
    let places = scratch.places();
    let path = store_at(
        &places.lists.join("bae"),
        &db::schema_before_over_cap(),
        BEFORE_OVER_CAP_STAMP,
    );
    migrate_stores(&places).unwrap();
    let conn = db::open(&path, db::Make::Never).unwrap();
    assert_eq!(
        db::schema_rows(&conn).unwrap(),
        db::schema_rows(&db::memory()).unwrap()
    );
}

/// A store from before builds recorded the hosts' CPU use and the simulator
/// boots a step waited for gains their tables and equals a fresh schema.
#[test]
fn a_store_from_before_host_usage_gains_its_tables() {
    let scratch = Scratch::new("move-host-usage");
    let places = scratch.places();
    let path = store_at(
        &places.lists.join("bae"),
        &db::schema_before_host_usage(),
        BEFORE_HOST_USAGE_STAMP,
    );
    migrate_stores(&places).unwrap();
    let conn = db::open(&path, db::Make::Never).unwrap();
    assert_eq!(
        db::schema_rows(&conn).unwrap(),
        db::schema_rows(&db::memory()).unwrap()
    );
}

/// A store from before builds recorded what work each app build step did
/// gains the table, which names the work of each step of `.app-build` it
/// recorded and of no capture step, test run or shots run, and equals a fresh
/// schema.
#[test]
fn a_store_from_before_step_work_names_the_work_of_each_plain_step() {
    let scratch = Scratch::new("move-step-work");
    let places = scratch.places();
    let path = store_at(
        &places.lists.join("bae"),
        &db::schema_before_step_work(),
        BEFORE_STEP_WORK_STAMP,
    );
    Connection::open(&path)
        .unwrap()
        .execute_batch(
            "INSERT INTO app_build_runs (id, started_at, repo, lane, checkout, built_ref, wait_ms, outcome)
                 VALUES (1, 1, 'bae', 'ios', 'side-1', 'main', 0, 'passed');
             INSERT INTO app_build_steps (run_id, position, name, kind, started_at, wall_ms, result) VALUES
                 (1, 0, 'ios-tests', 'step', 1, 1, 'passed'),
                 (1, 1, 'capture shots ios.album. ios.welcome.', 'step', 1, 1, 'passed'),
                 (1, 2, 'test AlbumTests', 'test', 1, 1, 'passed'),
                 (1, 3, 'shots ios.album.', 'shots', 1, 1, 'passed');",
        )
        .unwrap();
    migrate_stores(&places).unwrap();
    let conn = db::open(&path, db::Make::Never).unwrap();
    assert_eq!(
        db::schema_rows(&conn).unwrap(),
        db::schema_rows(&db::memory()).unwrap()
    );
    let works: Vec<(i64, String)> = conn
        .prepare("SELECT position, work FROM app_build_step_work ORDER BY position")
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .collect::<std::result::Result<_, _>>()
        .unwrap();
    assert_eq!(works, [(0, "step ios-tests".to_string())]);
}

/// A store from before builds recorded what each cargo run used gains the
/// table and equals a fresh schema.
#[test]
fn a_store_from_before_cargo_run_usage_gains_its_table() {
    let scratch = Scratch::new("move-cargo-run-usage");
    let places = scratch.places();
    let path = store_at(
        &places.lists.join("bae"),
        &db::schema_before_cargo_run_usage(),
        BEFORE_CARGO_RUN_USAGE_STAMP,
    );
    migrate_stores(&places).unwrap();
    let conn = db::open(&path, db::Make::Never).unwrap();
    assert_eq!(
        db::schema_rows(&conn).unwrap(),
        db::schema_rows(&db::memory()).unwrap()
    );
}

/// A store from before builds recorded when each judge last gave a verdict
/// gains the table and equals a fresh schema.
#[test]
fn a_store_from_before_judge_verdicts_gains_their_table() {
    let scratch = Scratch::new("move-judge-verdict");
    let places = scratch.places();
    let path = store_at(
        &places.lists.join("bae"),
        &db::schema_before_judge_verdict(),
        BEFORE_JUDGE_VERDICT_STAMP,
    );
    migrate_stores(&places).unwrap();
    let conn = db::open(&path, db::Make::Never).unwrap();
    assert_eq!(
        db::schema_rows(&conn).unwrap(),
        db::schema_rows(&db::memory()).unwrap()
    );
}

/// A store of the schema before builds recorded the calls on shot warnings
/// gains the table and equals a fresh schema.
#[test]
fn a_store_from_before_shot_warning_calls_gains_their_table() {
    let scratch = Scratch::new("move-shot-warning-call");
    let places = scratch.places();
    let path = store_at(
        &places.lists.join("bae"),
        &db::schema_before_shot_warning_call(),
        BEFORE_SHOT_WARNING_CALL_STAMP,
    );
    migrate_stores(&places).unwrap();
    let conn = db::open(&path, db::Make::Never).unwrap();
    assert_eq!(
        db::schema_rows(&conn).unwrap(),
        db::schema_rows(&db::memory()).unwrap()
    );
}

/// A store of the schema before builds recorded which app builds make
/// pictures gains the table and equals a fresh schema.
#[test]
fn a_store_from_before_picture_builds_gains_their_table() {
    let scratch = Scratch::new("move-picture-run");
    let places = scratch.places();
    let path = store_at(
        &places.lists.join("bae"),
        &db::schema_before_picture_run(),
        BEFORE_PICTURE_RUN_STAMP,
    );
    migrate_stores(&places).unwrap();
    let conn = db::open(&path, db::Make::Never).unwrap();
    assert_eq!(
        db::schema_rows(&conn).unwrap(),
        db::schema_rows(&db::memory()).unwrap()
    );
}

/// A store of the schema before builds recorded what each job waited for
/// gains the tables and equals a fresh schema.
#[test]
fn a_store_from_before_the_jobs_waits_gains_their_tables() {
    let scratch = Scratch::new("move-job-wait");
    let places = scratch.places();
    let path = store_at(
        &places.lists.join("bae"),
        &db::schema_before_job_wait(),
        BEFORE_JOB_WAIT_STAMP,
    );
    migrate_stores(&places).unwrap();
    let conn = db::open(&path, db::Make::Never).unwrap();
    assert_eq!(
        db::schema_rows(&conn).unwrap(),
        db::schema_rows(&db::memory()).unwrap()
    );
}

/// A grant that a store recorded before builds kept waits keeps its figures
/// and says that builds kept none of its waits.
#[test]
fn a_grant_from_before_the_jobs_waits_says_its_waits_were_not_kept() {
    let scratch = Scratch::new("move-job-wait-grant");
    let places = scratch.places();
    let path = store_at(
        &places.lists.join("bae"),
        &db::schema_before_job_wait(),
        BEFORE_JOB_WAIT_STAMP,
    );
    let conn = Connection::open(&path).unwrap();
    conn.execute_batch(
        "INSERT INTO builds_cargo_runs (id, worktree, started_at, subcommand, host, cores, load, ms)
             VALUES (1, '/d/bae', 100, 'test', 'm1', 10, 1.0, 30000);
         INSERT INTO builds_cargo_run_reservation (run_id, asked_ms, granted_ms, tools)
             VALUES (1, 100000, 160000, 4);",
    )
    .unwrap();
    drop(conn);
    migrate_stores(&places).unwrap();
    let conn = db::open(&path, db::Make::Never).unwrap();
    let grant: (i64, i64, u32, bool) = conn
        .query_row(
            "SELECT asked_ms, granted_ms, tools, waits_kept FROM builds_cargo_run_reservation WHERE run_id = 1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .unwrap();
    assert_eq!(grant, (100_000, 160_000, 4, false));
}

/// A store of the schema before builds recorded what each job was granted
/// and its CPU time over its run gains the tables and equals a fresh schema.
#[test]
fn a_store_from_before_the_jobs_records_gains_their_tables() {
    let scratch = Scratch::new("move-job-record");
    let places = scratch.places();
    let path = store_at(
        &places.lists.join("bae"),
        &db::schema_before_job_record(),
        BEFORE_JOB_RECORD_STAMP,
    );
    migrate_stores(&places).unwrap();
    let conn = db::open(&path, db::Make::Never).unwrap();
    assert_eq!(
        db::schema_rows(&conn).unwrap(),
        db::schema_rows(&db::memory()).unwrap()
    );
}

/// A store of the schema before builds recorded the most memory each cargo
/// run used gains the table and equals a fresh schema.
#[test]
fn a_store_from_before_cargo_run_memory_gains_its_table() {
    let scratch = Scratch::new("move-cargo-run-memory");
    let places = scratch.places();
    let path = store_at(
        &places.lists.join("bae"),
        &db::schema_before_cargo_run_memory(),
        BEFORE_CARGO_RUN_MEMORY_STAMP,
    );
    migrate_stores(&places).unwrap();
    let conn = db::open(&path, db::Make::Never).unwrap();
    assert_eq!(
        db::schema_rows(&conn).unwrap(),
        db::schema_rows(&db::memory()).unwrap()
    );
}

/// A store of the schema before builds recorded why each build compiled
/// gains the tables and equals a fresh schema.
#[test]
fn a_store_from_before_compile_reasons_gains_its_tables() {
    let scratch = Scratch::new("move-compile-reasons");
    let places = scratch.places();
    let path = store_at(
        &places.lists.join("bae"),
        &db::schema_before_compile_reasons(),
        BEFORE_COMPILE_REASONS_STAMP,
    );
    migrate_stores(&places).unwrap();
    let conn = db::open(&path, db::Make::Never).unwrap();
    assert_eq!(
        db::schema_rows(&conn).unwrap(),
        db::schema_rows(&db::memory()).unwrap()
    );
}

/// A store of the schema before builds recorded what each `builds run` job
/// used gains the table and equals a fresh schema.
#[test]
fn a_store_from_before_run_usage_gains_its_table() {
    let scratch = Scratch::new("move-run-usage");
    let places = scratch.places();
    let path = store_at(
        &places.lists.join("bae"),
        &db::schema_before_run_usage(),
        BEFORE_RUN_USAGE_STAMP,
    );
    migrate_stores(&places).unwrap();
    let conn = db::open(&path, db::Make::Never).unwrap();
    assert_eq!(
        db::schema_rows(&conn).unwrap(),
        db::schema_rows(&db::memory()).unwrap()
    );
}

/// Two processes that open a store from before run usage move it at once: the
/// one that waits for the write lock finds the move done and does nothing.
#[test]
fn two_moves_of_one_store_at_once_both_succeed() {
    let scratch = Scratch::new("move-twice");
    let places = scratch.places();
    let path = store_at(
        &places.lists.join("bae"),
        &db::schema_before_run_usage(),
        BEFORE_RUN_USAGE_STAMP,
    );
    let barrier = std::sync::Barrier::new(4);
    std::thread::scope(|scope| {
        let moves: Vec<_> = (0..4)
            .map(|_| {
                scope.spawn(|| {
                    barrier.wait();
                    move_store(&path)
                })
            })
            .collect();
        for moved in moves {
            moved.join().unwrap().unwrap();
        }
    });
    assert_eq!(db::stamp_at(&path).unwrap(), db::stamp());
}

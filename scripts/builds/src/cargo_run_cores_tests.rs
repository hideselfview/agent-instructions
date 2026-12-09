use super::*;
use crate::cargo_run::{CargoRun, record_run};
use crate::cargo_run_outcome::{Outcome, Tee, Watch};
use crate::host::Load;
use crate::testing::Scratch;
use std::io::Write;
use std::time::Duration;

fn used(cpu_ms: u64, wall_ms: u64, held_ms: u64) -> Used {
    Used {
        cpu_ms,
        wall_ms,
        held_ms,
    }
}

#[test]
fn the_figures_survive_their_line() {
    let line = used(4_200, 1_000, 3_000).line();
    assert_eq!(Used::in_line(&line), Some(Ok(used(4_200, 1_000, 3_000))));
}

#[test]
fn another_line_carries_no_figures() {
    assert_eq!(Used::in_line("   Compiling builds v0.1.0"), None);
}

#[test]
fn figures_that_do_not_read_are_an_error() {
    assert!(matches!(
        Used::in_line(&format!("{MARKER}{{\"cpu_ms\":")),
        Some(Err(_))
    ));
}

/// A host's line reaches the watch, and the tee that passes cargo's output on
/// to the caller leaves it out, with every other line printed.
#[test]
fn a_hosts_figures_reach_the_watch_and_not_the_caller() {
    let watch = Watch::default();
    let mut printed = Vec::new();
    {
        let mut tee = Tee::new(&mut printed, watch.clone());
        tee.write_all(b"   Compiling builds v0.1.0\n").unwrap();
        tee.write_all(format!("{}\n", used(7, 3, 2).line()).as_bytes())
            .unwrap();
        tee.write_all(b"    Finished `dev` profile\n").unwrap();
    }
    assert_eq!(
        String::from_utf8(printed).unwrap(),
        "   Compiling builds v0.1.0\n    Finished `dev` profile\n"
    );
    assert_eq!(watch.used(), Some(Ok(used(7, 3, 2))));
}

fn run_of(started_at: i64) -> CargoRun {
    CargoRun {
        worktree: "/d/bae".into(),
        started_at,
        subcommand: Some("nextest run".into()),
        host: "m1".into(),
        load: Load {
            cores: 10,
            one_minute: 4.0,
        },
        lock_wait: None,
        took: Duration::from_secs(30),
        hook_check: None,
        usage: None,
    }
}

/// A run with figures writes its row beside the run's; a run without writes
/// none.
#[test]
fn a_run_with_figures_records_them_and_a_run_without_records_none() {
    let scratch = Scratch::new("cargo-cores-record");
    let path = scratch.dir.join(crate::db::DATABASE);
    let measured = CargoRun {
        usage: Some(used(120_000, 30_000, 90_000)),
        ..run_of(100)
    };
    for run in [&measured, &run_of(200)] {
        record_run(&path, run, &[], &Outcome::passed(), (None, None)).unwrap();
    }
    let conn = crate::db::open_reader(&path).unwrap().unwrap();
    let rows: Vec<(i64, i64, i64, i64)> = conn
        .prepare(
            "SELECT r.started_at, c.cpu_ms, c.wall_ms, c.held_ms
             FROM builds_cargo_run_cores c JOIN builds_cargo_runs r ON r.id = c.run_id",
        )
        .unwrap()
        .query_map([], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
        })
        .unwrap()
        .map(|row| row.unwrap())
        .collect();
    assert_eq!(rows, [(100, 120_000, 30_000, 90_000)]);
}

/// A meter of a job beside no pool fails, naming the socket, since builds
/// could not say what the run held.
#[test]
fn a_meter_of_a_job_with_no_pool_fails() {
    let scratch = Scratch::new("cargo-cores-no-pool");
    let fifo = scratch.dir.join("pool").join("jobs").join("1.0");
    let said = held_now(&fifo).unwrap_err().text();
    assert!(said.contains("pool.sock"), "{said}");
}

/// The meter gives the token time the run's job held while cargo ran, as
/// the job's pool counts it.
#[test]
fn the_meter_gives_the_token_time_the_job_held() {
    let pool = crate::testing::TokenPool::start_at(crate::testing::test_dir("cargo-cores-held"), 2);
    let job = crate::token_pool_job::Joined::join(&pool.dir, 1_000, "cargo").unwrap();
    let scratch = Scratch::new("cargo-cores-meter");
    let watch = crate::step_meter::Watch {
        root: std::process::id() as i32,
        step: crate::step_meter::StepId::new("7.0".to_string(), &scratch.dir).unwrap(),
        simulator: None,
        gradle: false,
        since: crate::app_timing::now(),
    };
    let metered = Metered::start(watch, job.fifo()).unwrap();
    let token = crate::token_request::take(job.fifo(), &crate::token_pool::Want::one())
        .unwrap()
        .unwrap();
    // The pool counts a held token at each of its looks.
    let socket = crate::token_pool::socket(&pool.dir);
    while crate::token_pool_serve::held(&socket, job.fifo())
        .unwrap()
        .unwrap()
        .ms
        < 100
    {
        std::thread::sleep(crate::token_pool::TICK);
    }
    drop(token);
    let used = metered.finish().unwrap();
    assert!(used.held_ms >= 100, "{used:?}");
}

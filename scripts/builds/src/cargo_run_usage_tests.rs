use super::*;
use crate::cargo_run::{CargoRun, record_run};
use crate::cargo_run_outcome::{Outcome, Tee, Watch};
use crate::host::Load;
use crate::testing::Scratch;
use std::io::Write;
use std::time::Duration;

fn used(cpu_ms: u64, wall_ms: u64) -> Used {
    Used {
        cpu_ms,
        wall_ms,
        cpu: None,
    }
}

#[test]
fn the_figures_survive_their_line_and_other_lines_carry_none() {
    let line = used(4_200, 1_000).line();
    assert_eq!(Used::in_line(&line), Some(Ok(used(4_200, 1_000))));
    assert_eq!(Used::in_line("   Compiling builds v0.1.0"), None);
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
        tee.write_all(format!("{}\n", used(7, 3).line()).as_bytes())
            .unwrap();
        tee.write_all(b"    Finished `dev` profile\n").unwrap();
    }
    assert_eq!(
        String::from_utf8(printed).unwrap(),
        "   Compiling builds v0.1.0\n    Finished `dev` profile\n"
    );
    assert_eq!(watch.used(), Some(Ok(used(7, 3))));
}

fn run_of(started_at: i64) -> CargoRun {
    CargoRun {
        granted: None,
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

/// A run with a use writes its row beside the run's, with the repo and the
/// kind of its line; a run with none writes none.
#[test]
fn a_run_with_a_use_records_it_and_a_run_without_records_none() {
    let scratch = Scratch::new("cargo-usage-record");
    let path = scratch.dir.join(crate::db::DATABASE);
    let mut measured = run_of(100);
    measured.usage = Some(RunUsage {
        repo: "bae".into(),
        kind: "cargo nextest".into(),
        used: used(120_000, 30_000),
    });
    for run in [&measured, &run_of(200)] {
        record_run(&path, run, &[], &Outcome::passed(), None).unwrap();
    }
    let conn = crate::db::open_reader(&path).unwrap().unwrap();
    let rows: Vec<(i64, String, String, i64, i64)> = conn
        .prepare(
            "SELECT r.started_at, u.repo, u.kind, u.cpu_ms, u.wall_ms
             FROM builds_cargo_run_usage u JOIN builds_cargo_runs r ON r.id = u.run_id",
        )
        .unwrap()
        .query_map([], |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
            ))
        })
        .unwrap()
        .map(|row| row.unwrap())
        .collect();
    assert_eq!(
        rows,
        [(
            100,
            "bae".to_string(),
            "cargo nextest".to_string(),
            120_000,
            30_000
        )]
    );
}

/// The runs a hook check started come back with the use their rows record.
#[test]
fn a_hook_checks_run_reads_back_its_use() {
    let scratch = Scratch::new("cargo-usage-hook");
    let path = scratch.dir.join(crate::db::DATABASE);
    let mut run = run_of(100);
    run.hook_check = Some((50, 0));
    run.usage = Some(RunUsage {
        repo: "bae".into(),
        kind: "cargo clippy".into(),
        used: used(9_000, 3_000),
    });
    record_run(&path, &run, &[], &Outcome::passed(), None).unwrap();
    let conn = crate::db::open_reader(&path).unwrap().unwrap();
    let found = crate::cargo_run::hook_runs(&conn, "/d/bae", 50, &path).unwrap();
    assert_eq!(found[&0].usage, run.usage);
}

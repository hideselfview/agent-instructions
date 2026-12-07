use super::*;
use crate::cargo_run::{CargoRun, hook_runs, record_run};
use crate::cargo_run_outcome::Outcome;
use crate::cargo_run_usage::{RunUsage, Used};
use crate::host::Load;
use crate::testing::Scratch;
use std::time::Duration;

/// A run of the hook run that started at 100, at <position>, that took
/// <secs> seconds: one that booked its own cores has <granted> and <used>.
fn run(position: u32, secs: u64, (granted, used): (Option<Granted>, Option<Used>)) -> CargoRun {
    CargoRun {
        worktree: "/d/bae".into(),
        started_at: 100,
        subcommand: Some("test".into()),
        host: "m1".into(),
        load: Load {
            cores: 10,
            one_minute: 2.0,
        },
        lock_wait: None,
        took: Duration::from_secs(secs),
        hook_check: Some((100, position)),
        usage: used.map(|used| RunUsage {
            repo: "bae".into(),
            kind: "cargo test".into(),
            used,
        }),
        granted,
    }
}

/// A cargo run that booked its own cores keeps what it was granted and the
/// CPU time of each interval of its run, and reads them back with the run;
/// a run inside another job's booking keeps neither.
#[test]
fn a_cargo_run_reads_back_its_grant_and_its_intervals() {
    let scratch = Scratch::new("job-record-cargo");
    let path = scratch.dir.join(crate::db::DATABASE);
    let booked = run(
        0,
        30,
        (
            Some(Granted {
                asked_ms: 100_000,
                granted_ms: 160_000,
                cores: 4,
                tools: 4,
            }),
            Some(Used {
                cpu_ms: 90_000,
                wall_ms: 30_000,
                cpu: Some(vec![
                    CpuSample {
                        at_ms: 5_000,
                        cpu_ms: 20_000,
                    },
                    CpuSample {
                        at_ms: 30_000,
                        cpu_ms: 70_000,
                    },
                ]),
            }),
        ),
    );
    let inside = run(1, 10, (None, None));
    for each in [&booked, &inside] {
        record_run(&path, each, &[], &Outcome::passed(), None).unwrap();
    }
    let conn = crate::db::open_reader(&path).unwrap().unwrap();
    let read = hook_runs(&conn, "/d/bae", 100, &path).unwrap();
    assert_eq!((read.get(&0), read.get(&1)), (Some(&booked), Some(&inside)));
}

use crate::cargo_run::{CargoRun, record_run};
use crate::cargo_run_outcome::Outcome;
use crate::cargo_run_usage::{RunUsage, Used};
use crate::host::Load;
use crate::reservations::{Given, Grant, GrantRow, Granted, WaitReason, Waited};
use crate::step_meter::CpuSample;
use crate::testing::Scratch;
use std::time::Duration;

/// A cargo test on m1 that took <secs> seconds: one that booked its own
/// cores has <granted> and <used>.
fn run(secs: u64, (granted, used): (Option<Given>, Option<Used>)) -> CargoRun {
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
        hook_check: None,
        usage: used.map(|used| RunUsage {
            repo: "bae".into(),
            kind: "cargo test".into(),
            used,
        }),
        granted,
    }
}

/// A cargo run that booked its own cores keeps what it was granted, what it
/// waited for and the CPU time of each interval of its run; a run inside
/// another job's booking keeps none of them.
#[test]
fn a_cargo_run_keeps_its_grant_and_its_intervals() {
    let scratch = Scratch::new("cargo-run-reservation");
    let path = scratch.dir.join(crate::db::DATABASE);
    let given = Given {
        grant: Grant {
            asked_ms: 100_000,
            granted_ms: 160_000,
            tools: 4,
        },
        waits: vec![
            Waited {
                host: "m1".into(),
                reason: WaitReason::Line,
                ms: 20_000,
            },
            Waited {
                host: "this-mac".into(),
                reason: WaitReason::Cores,
                ms: 60_000,
            },
        ],
    };
    let intervals = vec![
        CpuSample {
            at_ms: 5_000,
            cpu_ms: 20_000,
        },
        CpuSample {
            at_ms: 30_000,
            cpu_ms: 70_000,
        },
    ];
    let booked = run(
        30,
        (
            Some(given.clone()),
            Some(Used {
                cpu_ms: 90_000,
                wall_ms: 30_000,
                cpu: Some(intervals.clone()),
                peak_bytes: 0,
            }),
        ),
    );
    record_run(&path, &booked, &[], &Outcome::passed(), (None, None)).unwrap();
    record_run(
        &path,
        &run(10, (None, None)),
        &[],
        &Outcome::passed(),
        (None, None),
    )
    .unwrap();
    let conn = crate::db::open_reader(&path).unwrap().unwrap();
    let grants: Vec<(i64, Granted)> = conn
        .prepare("SELECT run_id, asked_ms, granted_ms, tools, waits_kept FROM builds_cargo_run_reservation")
        .unwrap()
        .query_map([], |row| {
            Ok((
                row.get(0)?,
                GrantRow::from_row(row, 1)?
                    .with_waits(crate::cargo_run_wait::read(&conn, 1).unwrap()),
            ))
        })
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(grants, [(1, Granted::from(given))]);
    assert_eq!(crate::cargo_run_cpu::read(&conn, 1).unwrap(), intervals);
    assert_eq!(crate::cargo_run_cpu::read(&conn, 2).unwrap(), []);
}

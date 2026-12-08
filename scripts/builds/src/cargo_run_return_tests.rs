use super::*;
use crate::cargo_run_outcome::Outcome;
use crate::host::Load;
use std::time::Duration;

fn row(subcommand: &str, crates: &[&str]) -> Returned {
    Returned {
        run: CargoRun {
            granted: None,
            worktree: "/Users/me/dev/demo-worktrees/app-1".to_string(),
            started_at: 1_790_000_000,
            subcommand: Some(subcommand.to_string()),
            host: crate::host::LOCAL.to_string(),
            load: Load {
                cores: 10,
                one_minute: 3.5,
            },
            lock_wait: Some(Duration::from_millis(40)),
            took: Duration::from_millis(1500),
            hook_check: None,
            usage: None,
        },
        crates: crates.iter().map(|name| name.to_string()).collect(),
        outcome: Outcome::passed(),
        units: None,
    }
}

#[test]
fn rows_appended_by_separate_runs_all_come_back() {
    let scratch = crate::testing::Scratch::new("cargo-run-return-append");
    let file = scratch.dir.join("rows");
    let rows = [
        row("check", &["demo"]),
        row("nextest run", &["demo", "core"]),
    ];
    for each in &rows {
        append(&file, each).unwrap();
    }
    assert_eq!(
        parse(&std::fs::read_to_string(&file).unwrap()).unwrap(),
        rows
    );
}

#[test]
fn a_row_that_does_not_read_is_an_error_naming_it() {
    let error = parse("not json\n").unwrap_err().text();
    assert!(error.contains("not json"), "{error}");
    assert!(parse("").unwrap().is_empty());
}

#[test]
fn rows_record_as_runs_on_the_host_that_ran_them() {
    let scratch = crate::testing::Scratch::new("cargo-run-return-record");
    let path = scratch.dir.join(crate::db::DATABASE);
    record(
        &path,
        "m1",
        vec![row("check", &["demo"]), row("clippy", &[])],
    )
    .unwrap();
    let conn = crate::db::open_reader(&path).unwrap().unwrap();
    let runs: Vec<(String, String, String, i64, i64)> = conn
        .prepare("SELECT host, worktree, subcommand, cores, ms FROM builds_cargo_runs ORDER BY id")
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
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    let worktree = "/Users/me/dev/demo-worktrees/app-1";
    assert_eq!(
        runs,
        vec![
            ("m1".into(), worktree.into(), "check".into(), 10, 1500),
            ("m1".into(), worktree.into(), "clippy".into(), 10, 1500),
        ]
    );
    let crates: i64 = conn
        .query_row("SELECT COUNT(*) FROM builds_cargo_run_crate", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(crates, 1);
}

use super::*;
use crate::testing::Scratch;

#[test]
fn a_run_is_recorded_with_its_name_and_figures_and_the_database_is_made() {
    let scratch = Scratch::new("run-usage-record");
    let path = scratch.dir.join("builds.sqlite");
    let used = Used {
        cpu_ms: 7_000,
        wall_ms: 2_000,
        cpu: None,
        peak_bytes: 123,
    };
    record(&path, "solver", 1_700_000_000, &used).unwrap();
    let conn = crate::db::open(&path, crate::db::Make::Never).unwrap();
    let row: (String, i64, i64, i64, i64) = conn
        .query_row(
            "SELECT name, started_at, cpu_ms, wall_ms, peak_bytes FROM builds_run_usage",
            [],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                ))
            },
        )
        .unwrap();
    assert_eq!(
        row,
        ("solver".to_string(), 1_700_000_000, 7_000, 2_000, 123)
    );
}

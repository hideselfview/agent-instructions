use super::*;
use crate::procs::Process;

fn listing(rows: &[(i32, i32, &str)]) -> Processes {
    Processes::of(
        rows.iter()
            .map(|(pid, ppid, name)| Process {
                pid: *pid,
                ppid: *ppid,
                uid: 0,
                name: name.to_string(),
                started: 0,
            })
            .collect(),
    )
}

#[test]
fn a_daemon_counts_the_cpu_it_used_since_the_run_began() {
    let mut tally = Tally::default();
    let at = |first: u64, second: u64| {
        move |pid: i32| {
            Some(Duration::from_millis(match pid {
                60 => first,
                _ => second,
            }))
        }
    };
    let (start, later) = (at(5_000, 100), at(8_000, 100));
    tally.observe(
        &listing(&[(60, 1, "sccache")]),
        Some(11),
        &Readers { cpu: &start },
    );
    // The daemon used 3 s more by the next sample, and a second daemon began
    // meanwhile with 100 ms already used.
    let both = listing(&[(60, 1, "sccache"), (70, 1, "XCBBuildService")]);
    let read = Readers { cpu: &later };
    tally.observe(&both, Some(11), &read);
    // The second daemon ends before the last sample; what it used counts.
    tally.observe(&listing(&[(60, 1, "sccache")]), Some(11), &read);
    assert_eq!(tally.daemon_cpu(), Duration::from_millis(3_000 + 100));
}

#[test]
fn a_clients_own_sccache_process_in_the_commands_tree_is_not_a_daemon() {
    let mut tally = Tally::default();
    let cpu = |_: i32| Some(Duration::from_secs(1));
    tally.observe(
        &listing(&[(11, 10, "cargo"), (12, 11, "sccache")]),
        Some(11),
        &Readers { cpu: &cpu },
    );
    assert!(tally.daemons.is_empty());
}

#[test]
fn a_measured_command_reports_its_status_and_cpu() {
    let (code, measures) = run_measured(&[
        "sh".to_string(),
        "-c".to_string(),
        "i=0; while [ $i -lt 30000 ]; do i=$((i+1)); done; exit 3".to_string(),
    ])
    .unwrap();
    assert_eq!(code, 3);
    assert!(measures.cpu_ms > 0, "{measures:?}");
}

#[test]
fn the_measures_file_is_written_whole_and_reads_back() {
    let scratch = crate::testing::Scratch::new("step-measure-file");
    let file = scratch.dir.join("measures");
    let measures = Measures { cpu_ms: 1234 };
    write(&file, &measures).unwrap();
    assert_eq!(
        Measures::parse(&std::fs::read_to_string(&file).unwrap()).unwrap(),
        measures
    );
    assert!(!file.with_extension("part").exists());
}

#[test]
fn a_measure_with_no_command_fails() {
    assert!(cmd_measure(&["file".to_string(), "--".to_string()]).is_err());
    assert!(cmd_measure(&["file".to_string()]).is_err());
}

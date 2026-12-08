use super::*;
use crate::cargo_run::{CargoRun, record_run};
use crate::cargo_run_outcome::{Outcome, Tee, Watch};
use crate::host::Load;
use crate::testing::Scratch;
use std::io::Write;
use std::time::Duration;

/// What `cargo build -v` printed for a crate with a changed source file, a
/// dependency it reused and a crate no earlier build made.
const SAMPLE: &str = "\
       Fresh serde v1.0.0
       Dirty p v0.1.0 (/w/p): the file `src/main.rs` has changed (1796754374.3s, 1s after last build at 1796754373.3s)
   Compiling p v0.1.0 (/w/p)
     Running `sccache /t/rustc --crate-name p --edition=2021 src/main.rs`
   Compiling q v0.2.0 (/w/q)
     Running `sccache /t/rustc --crate-name q --edition=2021 q/src/lib.rs`
    Finished `dev` profile [unoptimized + debuginfo] target(s) in 1.16s
";

fn read(text: &str) -> Units {
    let mut reader = Reader::default();
    for line in text.lines() {
        reader.line(line);
    }
    reader.units().unwrap()
}

#[test]
fn the_reader_keeps_each_dirty_unit_with_its_reason_and_counts_the_fresh_ones() {
    assert_eq!(
        read(SAMPLE),
        Units {
            compiled: vec![
                Compiled {
                    unit: "p v0.1.0 (/w/p)".into(),
                    reason: Some(
                        "the file `src/main.rs` has changed (1796754374.3s, 1s after last build at 1796754373.3s)"
                            .into()
                    ),
                },
                // No `Dirty` line came before this compile: no earlier build
                // left a fingerprint of the unit.
                Compiled {
                    unit: "q v0.2.0 (/w/q)".into(),
                    reason: None,
                },
            ],
            fresh: 1,
        }
    );
}

#[test]
fn units_with_one_name_each_keep_their_reason_and_a_colored_line_reads_as_a_plain_one() {
    let units = read(
        "\u{1b}[0m\u{1b}[1m\u{1b}[32m   Dirty\u{1b}[0m p v0.1.0 (/w/p): the dependency `q` was rebuilt\n\
         \u{1b}[0m   Dirty p v0.1.0 (/w/p): the environment variable FOO changed\n\
         Compiling p v0.1.0 (/w/p)\n",
    );
    // The colored word is cargo's `Dirty` too once the colors are gone.
    assert_eq!(
        units
            .compiled
            .iter()
            .map(|compiled| compiled.reason.as_deref())
            .collect::<Vec<_>>(),
        vec![
            Some("the dependency `q` was rebuilt"),
            Some("the environment variable FOO changed")
        ]
    );
}

#[test]
fn a_hosts_line_carries_the_units_and_other_lines_carry_none() {
    let units = read(SAMPLE);
    assert_eq!(Units::in_line(&units.line()), Some(Ok(units)));
    assert_eq!(Units::in_line("   Compiling builds v0.1.0"), None);
    assert!(matches!(
        Units::in_line(&format!("{MARKER}{{\"compiled\":")),
        Some(Err(_))
    ));
}

fn adds(line: &str) -> bool {
    added_by_verbose(line.as_bytes())
}

#[test]
fn a_fresh_line_is_added_by_dash_v() {
    assert!(adds("       Fresh serde v1.0.0\n"));
}

#[test]
fn a_dirty_line_is_added_by_dash_v() {
    assert!(adds(
        "       Dirty p v0.1.0 (/w/p): the file `src/main.rs` has changed\n"
    ));
}

#[test]
fn the_compilers_command_line_is_added_by_dash_v() {
    assert!(adds(
        "     Running `sccache /t/rustc --crate-name p --edition=2021 src/main.rs`\n"
    ));
}

#[test]
fn a_build_scripts_program_is_added_by_dash_v() {
    assert!(adds(
        "     Running `/w/target/debug/build/p-1a/build-script-build`\n"
    ));
}

// cargo prints the next lines with or without `-v`, or in place of its own
// line, and the caller needs them.
#[test]
fn a_compiling_line_is_not_added_by_dash_v() {
    assert!(!adds("   Compiling p v0.1.0 (/w/p)\n"));
}

#[test]
fn a_test_programs_running_line_is_not_added_by_dash_v() {
    assert!(!adds("     Running `/w/target/debug/deps/p-167253`\n"));
}

#[test]
fn the_running_line_of_unittests_is_not_added_by_dash_v() {
    assert!(!adds(
        "     Running unittests src/main.rs (target/debug/deps/p-167253)\n"
    ));
}

#[test]
fn a_finished_line_is_not_added_by_dash_v() {
    assert!(!adds(
        "    Finished `dev` profile [unoptimized + debuginfo] target(s) in 1.16s\n"
    ));
}

#[test]
fn a_warning_is_not_added_by_dash_v() {
    assert!(!adds("warning: unused variable: `x`\n"));
}

fn unread_error(text: &str) -> String {
    let mut reader = Reader::default();
    for line in text.lines() {
        reader.line(line);
    }
    reader.units().unwrap_err()
}

/// A `Dirty` line the reader cannot split into a unit and a reason is an
/// error of the run, not a unit that has no reason.
#[test]
fn a_dirty_line_without_a_colon_is_an_error_not_a_unit_with_none() {
    let said = unread_error("Dirty p v0.1.0 (/w/p)\nCompiling p v0.1.0 (/w/p)\n");
    assert!(said.contains("Dirty p v0.1.0 (/w/p)"), "{said}");
}

#[test]
fn a_dirty_line_with_an_empty_reason_is_an_error_not_a_unit_with_none() {
    let said = unread_error("Dirty p v0.1.0 (/w/p): \nCompiling p v0.1.0 (/w/p)\n");
    assert!(said.contains("Dirty p v0.1.0 (/w/p)"), "{said}");
}

fn words(args: &[&str]) -> Vec<String> {
    args.iter().map(|arg| arg.to_string()).collect()
}

#[test]
fn builds_adds_dash_v_only_to_a_relayed_compile_whose_caller_named_no_verbosity() {
    let of = |subcommand: &[&str], args: &[&str], relayed| {
        Verbosity::of(&words(subcommand), &words(args), relayed)
    };
    assert_eq!(of(&["build"], &["-p", "bae"], true), Verbosity::Added);
    assert_eq!(of(&["test"], &["--", "-v"], true), Verbosity::Added);
    assert_eq!(of(&["build"], &["--verbose"], true), Verbosity::Callers);
    assert_eq!(of(&["build"], &["-vv"], true), Verbosity::Callers);
    assert_eq!(of(&["build"], &["-q"], true), Verbosity::Unread);
    assert_eq!(of(&["build"], &["--quiet", "-v"], true), Verbosity::Unread);
    // cargo prints to a terminal itself.
    assert_eq!(of(&["build"], &[], false), Verbosity::Unread);
    // `run` and `install` print a `Running` line that -v would hide, and
    // nextest's `-v` is its own.
    assert_eq!(of(&["run"], &[], true), Verbosity::Unread);
    assert_eq!(of(&["install"], &[], true), Verbosity::Unread);
    assert_eq!(of(&["nextest", "run"], &[], true), Verbosity::Unread);
    assert_eq!(Verbosity::Added.added(), Some("-v"));
    assert_eq!(Verbosity::Callers.added(), None);
}

/// The watch of a run that added `-v` reads the units from cargo's stderr,
/// the caller sees what cargo prints without `-v`, and the run's excerpt
/// holds none of the added lines.
#[test]
fn a_run_that_added_dash_v_reads_the_units_and_the_caller_sees_no_added_line() {
    let watch = Watch::default();
    watch.reading_units();
    let mut printed = Vec::new();
    {
        let mut tee = Tee::new(&mut printed, watch.clone()).of_stderr(Verbosity::Added);
        for line in SAMPLE.lines() {
            tee.write_all(format!("{line}\n").as_bytes()).unwrap();
        }
        tee.write_all(b"error: could not compile `q`\n").unwrap();
    }
    assert_eq!(
        String::from_utf8(printed).unwrap(),
        "   Compiling p v0.1.0 (/w/p)\n   Compiling q v0.2.0 (/w/q)\n    Finished `dev` profile [unoptimized + debuginfo] target(s) in 1.16s\nerror: could not compile `q`\n"
    );
    assert_eq!(watch.local_units(), Some(Ok(read(SAMPLE))));
    let outcome = watch.outcome(101);
    assert_eq!(
        outcome.excerpt.as_deref(),
        Some("error: could not compile `q`")
    );
}

/// A caller that named `-v` sees every line, and the same units are read.
#[test]
fn a_caller_who_named_dash_v_sees_every_line_and_builds_reads_the_units() {
    let watch = Watch::default();
    watch.reading_units();
    let mut printed = Vec::new();
    {
        let mut tee = Tee::new(&mut printed, watch.clone()).of_stderr(Verbosity::Callers);
        for line in SAMPLE.lines() {
            tee.write_all(format!("{line}\n").as_bytes()).unwrap();
        }
    }
    assert_eq!(String::from_utf8(printed).unwrap(), SAMPLE);
    assert_eq!(watch.local_units(), Some(Ok(read(SAMPLE))));
}

/// A test program's own output on stdout is no cargo line.
#[test]
fn a_line_on_a_stream_that_is_not_cargos_stderr_tells_no_unit() {
    let watch = Watch::default();
    watch.reading_units();
    let mut tee = Tee::new(Vec::new(), watch.clone());
    tee.write_all(b"   Compiling not-cargo v1.0.0\n").unwrap();
    drop(tee);
    assert_eq!(watch.local_units(), Some(Ok(Units::default())));
}

/// A host's units reach the watch, which gives them to the run here, and the
/// tee leaves the line out of what the caller sees.
#[test]
fn a_hosts_units_reach_the_watch_and_not_the_caller() {
    let watch = Watch::default();
    let units = read(SAMPLE);
    let mut printed = Vec::new();
    {
        let mut tee = Tee::new(&mut printed, watch.clone());
        tee.write_all(b"   Compiling p v0.1.0\n").unwrap();
        tee.write_all(format!("{}\n", units.line()).as_bytes())
            .unwrap();
    }
    assert_eq!(
        String::from_utf8(printed).unwrap(),
        "   Compiling p v0.1.0\n"
    );
    assert_eq!(watch.hosted_units(), Some(Ok(units)));
    // The run here took none of its own: a host's line is no local unit.
    assert_eq!(watch.local_units(), None);
    assert_eq!(Watch::default().hosted_units(), None);
}

fn run_of(started_at: i64) -> CargoRun {
    CargoRun {
        granted: None,
        worktree: "/d/bae".into(),
        started_at,
        subcommand: Some("build".into()),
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

/// A run with units writes its rows and its count of fresh units; a run that
/// has none writes neither, and the units read back as they went in.
#[test]
fn a_run_records_its_units_and_a_run_without_records_none() {
    let scratch = Scratch::new("cargo-unit-record");
    let path = scratch.dir.join(crate::db::DATABASE);
    let units = read(SAMPLE);
    record_run(
        &path,
        &run_of(100),
        &[],
        &Outcome::passed(),
        (None, Some(&units)),
    )
    .unwrap();
    record_run(&path, &run_of(200), &[], &Outcome::passed(), (None, None)).unwrap();
    // A run that compiled nothing has its count and no unit.
    let reused = Units {
        compiled: Vec::new(),
        fresh: 3,
    };
    record_run(
        &path,
        &run_of(300),
        &[],
        &Outcome::passed(),
        (None, Some(&reused)),
    )
    .unwrap();
    let conn = crate::db::open_reader(&path).unwrap().unwrap();
    let ids: Vec<i64> = conn
        .prepare("SELECT id FROM builds_cargo_runs ORDER BY started_at")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<std::result::Result<_, _>>()
        .unwrap();
    assert_eq!(read_back(&conn, ids[0]), Some(units));
    assert_eq!(read_back(&conn, ids[1]), None);
    assert_eq!(read_back(&conn, ids[2]), Some(reused));
}

fn read_back(conn: &Connection, run: i64) -> Option<Units> {
    super::read(conn, run).unwrap()
}

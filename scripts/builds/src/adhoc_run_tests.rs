use super::*;
use crate::run_usage::record;
use crate::testing::Scratch;

const MB: u64 = 1 << 20;

fn used(cpu_ms: u64, wall_ms: u64, peak_bytes: u64) -> Used {
    Used {
        cpu_ms,
        wall_ms,
        cpu: None,
        peak_bytes,
    }
}

/// A store in <places> that a job of a project's repo records into.
fn store(places: &Places) -> std::path::PathBuf {
    let folder = places.lists.join("bae");
    std::fs::create_dir_all(&folder).unwrap();
    folder.join(crate::db::DATABASE)
}

fn flags(cores: Option<u32>, memory: Option<u64>) -> Flags {
    Flags {
        cores: cores.map(|cores| Booking::flagged(cores).unwrap()),
        memory,
    }
}

#[test]
fn a_memory_size_reads_in_megabytes_and_gigabytes() {
    assert_eq!(memory_bytes("512M").unwrap(), 512 * MB);
    assert_eq!(memory_bytes("2G").unwrap(), 2 << 30);
}

#[test]
fn a_memory_size_without_a_unit_is_refused() {
    assert!(memory_bytes("12").is_err());
}

#[test]
fn a_memory_size_with_a_decimal_is_refused() {
    assert!(memory_bytes("1.5G").is_err());
}

#[test]
fn an_empty_memory_size_is_refused() {
    assert!(memory_bytes("").is_err());
}

#[test]
fn a_command_is_named_for_its_program_unless_named() {
    assert_eq!(default_name("python3"), "python3");
    assert_eq!(default_name("/usr/bin/find"), "find");
}

/// A job books the cores and the memory its flags give, and needs no
/// measured run for them.
#[test]
fn a_job_books_its_stated_cores_and_memory() {
    let scratch = Scratch::new("run-stated");
    let places = scratch.places();
    let weight = weight(
        (&places, &crate::testing::live_rule(&places)),
        "solver",
        flags(Some(4), Some(2048 * MB)),
    )
    .unwrap();
    assert_eq!(weight.booking.cores, 4);
    assert_eq!(weight.memory, 2048 * MB);
}

/// With no flags, a job books what the latest measured runs of its name used:
/// the cores they kept busy and the most memory any had.
#[test]
fn a_job_books_what_its_name_measured() {
    let scratch = Scratch::new("run-measured");
    let places = scratch.places();
    let path = store(&places);
    record(&path, "solver", 100, &used(6_000, 2_000, 900 * MB)).unwrap();
    record(&path, "solver", 200, &used(5_900, 2_000, 1500 * MB)).unwrap();
    record(&path, "other", 300, &used(60_000, 1_000, 9000 * MB)).unwrap();
    let weight = weight(
        (&places, &crate::testing::live_rule(&places)),
        "solver",
        flags(None, None),
    )
    .unwrap();
    assert_eq!(weight.booking.cores, 3);
    assert_eq!(weight.memory, 1500 * MB);
    assert_eq!(weight.booking.from, "2 measured runs of solver");
    // A flag outranks the measured number for its own figure only.
    let weight = super::weight(
        (&places, &crate::testing::live_rule(&places)),
        "solver",
        flags(Some(1), None),
    )
    .unwrap();
    assert_eq!((weight.booking.cores, weight.memory), (1, 1500 * MB));
}

/// A name with no measured run has nothing to book by, so the job fails and
/// says which flag it lacks.
#[test]
fn an_unmeasured_job_needs_both_flags() {
    let scratch = Scratch::new("run-unmeasured");
    let places = scratch.places();
    let Err(Fail::Message(said)) = weight(
        (&places, &crate::testing::live_rule(&places)),
        "solver",
        flags(None, Some(MB)),
    ) else {
        panic!("a job with no cores");
    };
    assert!(said.contains("--cores N"), "{said}");
    let Err(Fail::Message(said)) = weight(
        (&places, &crate::testing::live_rule(&places)),
        "solver",
        flags(Some(2), None),
    ) else {
        panic!("a job with no memory");
    };
    assert!(said.contains("--memory SIZE"), "{said}");
}

/// A run that used no time has no cores to show, and counts for nothing.
#[test]
fn a_measured_run_that_took_no_time_books_nothing() {
    let scratch = Scratch::new("run-instant");
    let places = scratch.places();
    record(&store(&places), "solver", 100, &used(0, 0, MB)).unwrap();
    assert!(
        weight(
            (&places, &crate::testing::live_rule(&places)),
            "solver",
            flags(None, None)
        )
        .is_err()
    );
}

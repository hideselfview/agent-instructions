use super::*;
use crate::host_memory::Pressure;

const GB: u64 = 1 << 30;

/// What `builds host memory-here` prints reads back as what it measured.
#[test]
fn the_printed_lines_read_back() {
    let measured = Measured {
        total: 64 * GB,
        reserve: 20 * GB,
        gradle_running: true,
        devices: BTreeMap::from([
            ("UDID-1".to_string(), 11 * GB),
            ("UDID-2".to_string(), 5 * GB),
        ]),
        pressure: Pressure::Warning,
    };
    assert_eq!(Measured::parse(&measured.lines()).unwrap(), measured);
    let none = Measured {
        devices: BTreeMap::new(),
        ..measured
    };
    assert_eq!(Measured::parse(&none.lines()).unwrap(), none);
}

/// Lines that lack a number fail and name the key.
#[test]
fn lines_without_a_number_fail() {
    let said =
        Measured::parse("memory_total=1\nmemory_reserve=x\ngradle_running=0\ndevice_memory=\nmemory_pressure_level=1\n")
            .unwrap_err()
            .text();
    assert!(said.contains("memory_reserve"), "{said}");
    let said = Measured::parse(
        "memory_total=1\nmemory_reserve=1\ngradle_running=0\ndevice_memory=UDID-1:x\nmemory_pressure_level=1\n",
    )
    .unwrap_err()
    .text();
    assert!(said.contains("UDID-1:x"), "{said}");
}

/// An answer with no pressure level, as an older builds prints, fails and names
/// the missing line.
#[test]
fn an_answer_with_no_pressure_level_fails_naming_the_line() {
    let said =
        Measured::parse("memory_total=1\nmemory_reserve=1\ngradle_running=0\ndevice_memory=\n")
            .unwrap_err()
            .text();
    assert!(said.contains("memory_pressure_level"), "{said}");
}

/// The memory builds can book is the host's less the reserve.
#[test]
fn the_bookable_memory_is_the_total_less_the_reserve() {
    let measured = Measured {
        total: 64 * GB,
        reserve: 20 * GB,
        gradle_running: false,
        devices: BTreeMap::new(),
        pressure: Pressure::Normal,
    };
    assert_eq!(measured.bookable(), 44 * GB);
}

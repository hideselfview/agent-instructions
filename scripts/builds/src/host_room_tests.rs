use super::*;

const GB: u64 = 1 << 30;

/// What `builds host memory-here` prints reads back as what it measured.
#[test]
fn the_printed_lines_read_back() {
    let measured = Measured {
        total: 64 * GB,
        reserve: 20 * GB,
        gradle_running: true,
    };
    assert_eq!(Measured::parse(&measured.lines()).unwrap(), measured);
}

/// Lines that lack a number fail and name the key.
#[test]
fn lines_without_a_number_fail() {
    let said = Measured::parse("memory_total=1\nmemory_reserve=x\ngradle_running=0\n")
        .unwrap_err()
        .text();
    assert!(said.contains("memory_reserve"), "{said}");
}

/// The memory builds can book is the host's less the reserve.
#[test]
fn the_bookable_memory_is_the_total_less_the_reserve() {
    let measured = Measured {
        total: 64 * GB,
        reserve: 20 * GB,
        gradle_running: false,
    };
    assert_eq!(measured.bookable(), 44 * GB);
}

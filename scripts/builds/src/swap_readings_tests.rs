use super::*;
use crate::testing::Scratch;

const NOW: i64 = 1_795_069_061;

fn reading(host: &str, seconds_ago: i64, swap_mib: f64) -> Reading {
    Reading {
        host: host.to_string(),
        at: NOW - seconds_ago,
        swap_mib,
    }
}

/// The growth is the swap now less the least swap of the host's readings in
/// the window; another host's readings and old ones count for nothing.
#[test]
fn the_growth_is_over_the_least_reading_of_the_host_in_the_window() {
    let readings = [
        reading("m1", 900, 0.0),
        reading("m1", 240, 1000.0),
        reading("m1", 120, 1400.0),
        reading("local", 120, 0.0),
    ];
    assert_eq!(growth(&readings, "m1", NOW, 1800.0), 800.0);
    assert_eq!(growth(&readings, "m1", NOW, 900.0), 0.0, "swap shrank");
    assert_eq!(growth(&readings, "m2", NOW, 1800.0), 0.0, "no reading");
    assert_eq!(
        growth(&[reading("m1", 900, 0.0)], "m1", NOW, 1800.0),
        0.0,
        "a reading older than the window says nothing"
    );
}

/// `note` returns the growth over the earlier readings, and keeps the new one
/// for the next probe.
#[test]
fn a_probe_learns_the_growth_from_the_probes_before_it() {
    let home = Scratch::new("swap-readings");
    assert_eq!(note(&home.dir, "m1", NOW - 120, 1000.0).unwrap(), 0.0);
    assert_eq!(note(&home.dir, "m1", NOW, 1700.0).unwrap(), 700.0);
    let kept: Vec<Reading> = crate::readings_file::read(&file(&home.dir)).unwrap();
    assert_eq!(kept.len(), 2);
}

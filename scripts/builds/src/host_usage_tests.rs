use super::*;
use crate::lists::fixtures::make_store;

const NOW: i64 = 1_800_000_000;

#[test]
fn the_cpu_shares_of_the_last_fifteen_minutes_are_averaged_for_each_host() {
    let scratch = crate::testing::Scratch::new("host-usage-cpu");
    let places = scratch.places();
    let store = make_store(&places, &["bae"]);
    let mut db = crate::db::open(&store.database(), crate::db::Make::Never).unwrap();
    for (at, local, m1) in [
        (NOW - 1000, 10, 100),
        (NOW - 600, 30, 80),
        (NOW - 30, 20, 90),
    ] {
        let tx = db.transaction().unwrap();
        record_cpu(
            &tx,
            at,
            &[("local".to_string(), local), ("m1".to_string(), m1)],
        )
        .unwrap();
        tx.commit().unwrap();
    }
    drop(db);
    let recent = recent(&[store], NOW).unwrap();
    assert_eq!(
        recent.cpu,
        BTreeMap::from([("local".to_string(), (25, 2)), ("m1".to_string(), (85, 2))]),
        "the sample 1000 seconds ago is older than the window"
    );
    assert!(recent.boot_waits.is_empty());
}

#[test]
fn a_boot_a_step_waited_for_is_counted_once_for_its_host() {
    let scratch = crate::testing::Scratch::new("host-usage-boots");
    let places = scratch.places();
    let store = make_store(&places, &["bae"]);
    record_boot_wait(&places, "local", "builds-1", NOW - 100);
    record_boot_wait(&places, "local", "builds-2", NOW - 50);
    record_boot_wait(&places, "local", "builds-2", NOW - 50);
    record_boot_wait(&places, "m1", "builds-1", NOW - 2000);
    let recent = recent(&[store], NOW).unwrap();
    assert_eq!(
        recent.boot_waits,
        BTreeMap::from([("local".to_string(), 2)])
    );
}

#[test]
fn a_store_this_builds_cannot_read_is_named_and_does_not_fail_the_reading() {
    let scratch = crate::testing::Scratch::new("host-usage-unread");
    let places = scratch.places();
    let store = make_store(&places, &["bae"]);
    std::fs::write(store.database(), "not a database").unwrap();
    let recent = recent(&[store], NOW).unwrap();
    assert!(recent.cpu.is_empty() && recent.boot_waits.is_empty());
    assert_eq!(recent.unread.len(), 1);
    assert!(
        recent.unread[0].starts_with("project demo: "),
        "{:?}",
        recent.unread
    );
}

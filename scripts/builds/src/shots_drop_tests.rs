use super::*;
use crate::lists::fixtures::{NOON, make_store_named, stamp};
use crate::testing::Scratch;

#[test]
fn a_drop_is_read_for_its_branch_with_who_and_why() {
    let scratch = Scratch::new("records-drops");
    let places = scratch.places();
    let store = make_store_named(&places, "demo", &["bae"]);
    for (branch, at) in [("work", NOON - 1), ("work", NOON), ("other", NOON)] {
        let stamp = stamp(at);
        store
            .write(&stamp, "drop shots", |db| {
                record_drop(db, ("bae", branch), ("mac", "mac.a."), "moved", &stamp)
            })
            .unwrap();
    }
    assert_eq!(
        drops(&places, "bae", "work", NOON).unwrap(),
        [Drop {
            prefix: "mac.a.".to_string(),
            by: stamp(NOON).by,
            why: "moved".to_string(),
        }]
    );
}

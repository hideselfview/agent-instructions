use super::*;
use crate::capped_store::{Folder, Use};
use crate::testing::{Scratch, fill};

/// A folder unit of <kib> KiB at <root>/<name>, last used at <used>.
fn unit(root: &Path, name: &str, kib: usize, used: i64) -> Kept {
    let path = root.join(name);
    fill(&path.join("f"), kib);
    Kept::Folder {
        folder: Folder {
            reader_lock: Some(path.join("f")),
            path,
        },
        last_use: Use::At(used),
        what: "a test unit",
    }
}

fn units(root: &Path) -> Vec<Kept> {
    let mut kept = Vec::new();
    for (name, path) in crate::capped_store::tops_in(root).unwrap() {
        let used: i64 = name.trim_start_matches('u').parse().unwrap();
        kept.push(Kept::Folder {
            folder: Folder {
                reader_lock: Some(path.join("f")),
                path,
            },
            last_use: Use::At(used),
            what: "a test unit",
        });
    }
    kept
}

#[test]
fn an_add_that_fits_counts_itself_and_lists_nothing() {
    let scratch = Scratch::new("room-fits");
    let root = scratch.dir.join("store");
    let room = Room {
        root: &root,
        group: &root,
        cap_kib: 1024,
    };
    assert_eq!(room.make_room(100, || Ok(Vec::new())).unwrap(), Made::Room);
    let listed = std::cell::Cell::new(false);
    let made = room.make_room(100, || {
        listed.set(true);
        Ok(Vec::new())
    });
    assert_eq!(made.unwrap(), Made::Room);
    assert!(!listed.get(), "an add under the ledger listed the units");
    assert_eq!(room.read_ledger().unwrap(), Some(200));
}

#[test]
fn an_add_past_the_cap_deletes_the_least_recently_used_first() {
    let scratch = Scratch::new("room-lru");
    let root = scratch.dir.join("store");
    // 600 KiB held and 300 added pass the cap's seven eighths (896 KiB) by
    // less than one unit.
    for (name, used) in [("u1", 1), ("u3", 3), ("u2", 2)] {
        let _ = unit(&root, name, 200, used);
    }
    let room = Room {
        root: &root,
        group: &root,
        cap_kib: 1024,
    };
    assert_eq!(
        room.make_room(300, || Ok(units(&root))).unwrap(),
        Made::Room
    );
    let left: Vec<String> = crate::capped_store::tops_in(&root)
        .unwrap()
        .into_iter()
        .map(|(name, _)| name)
        .collect();
    assert_eq!(left, ["u2", "u3"], "the oldest unit should go first");
    let ledger = room.read_ledger().unwrap().unwrap();
    assert!((700..=896).contains(&ledger), "{ledger}");
}

#[test]
fn a_unit_a_reader_holds_stays_and_the_next_goes() {
    let scratch = Scratch::new("room-held");
    let root = scratch.dir.join("store");
    for (name, used) in [("u1", 1), ("u2", 2), ("u3", 3)] {
        let _ = unit(&root, name, 300, used);
    }
    let reader = crate::flock::lock_creating(&root.join("u1/f"), libc::LOCK_SH).unwrap();
    let room = Room {
        root: &root,
        group: &root,
        cap_kib: 1024,
    };
    assert_eq!(
        room.make_room(300, || Ok(units(&root))).unwrap(),
        Made::Room
    );
    drop(reader);
    assert!(
        root.join("u1").exists(),
        "a unit a reader holds was deleted"
    );
    assert!(!root.join("u2").exists());
}

#[test]
fn a_unit_over_the_cap_is_not_kept() {
    let scratch = Scratch::new("room-big");
    let root = scratch.dir.join("store");
    let room = Room {
        root: &root,
        group: &root,
        cap_kib: 1024,
    };
    assert_eq!(
        room.make_room(2048, || Ok(Vec::new())).unwrap(),
        Made::NoRoom
    );
}

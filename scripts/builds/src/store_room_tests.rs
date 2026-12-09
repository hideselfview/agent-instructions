use super::*;
use crate::testing::{Scratch, fill};

/// A unit of <kib> KiB at <root>/<name>, whose reader lock is its file.
fn unit(root: &Path, name: &str, kib: usize) {
    fill(&root.join(name).join("f"), kib);
}

/// Every unit at the top of <root>, each last used at the number in its name.
fn units(root: &Path) -> Vec<Unit> {
    let mut units = Vec::new();
    for (name, path) in crate::capped_store::tops_in(root).unwrap() {
        let used: i64 = name.trim_start_matches('u').parse().unwrap();
        units.push(Unit {
            folder: Folder {
                reader_lock: Some(path.join("f")),
                path,
            },
            last_use: Use::At(used),
        });
    }
    units
}

/// Whether a unit of <kib> KiB fits once <room> made room for it.
fn fits(room: &Room, kib: u64, listed: impl FnOnce() -> Result<Vec<Unit>>) -> bool {
    let (turn, fits) = room.make_room(kib, listed).unwrap();
    turn.finish().unwrap();
    fits
}

fn names(root: &Path) -> Vec<String> {
    crate::capped_store::tops_in(root)
        .unwrap()
        .into_iter()
        .map(|(name, _)| name)
        .collect()
}

#[test]
fn an_add_that_fits_counts_itself_and_lists_nothing() {
    let scratch = Scratch::new("room-fits");
    let root = scratch.dir.join("store");
    let room = Room {
        root: &root,
        cap_kib: 1024,
    };
    assert!(fits(&room, 100, || Ok(Vec::new())));
    let listed = std::cell::Cell::new(false);
    assert!(fits(&room, 100, || {
        listed.set(true);
        Ok(Vec::new())
    }));
    assert!(!listed.get(), "an add under the ledger listed the units");
    assert_eq!(room.read_ledger().unwrap(), Some(200));
}

#[test]
fn an_add_past_the_cap_deletes_the_least_recently_used_first() {
    let scratch = Scratch::new("room-lru");
    let root = scratch.dir.join("store");
    // 600 KiB held and 300 added pass the cap's seven eighths (896 KiB) by
    // less than one unit.
    for name in ["u1", "u3", "u2"] {
        unit(&root, name, 200);
    }
    let room = Room {
        root: &root,
        cap_kib: 1024,
    };
    assert!(fits(&room, 300, || Ok(units(&root))));
    assert_eq!(
        names(&root),
        ["u2", "u3"],
        "the oldest unit should go first"
    );
    let ledger = room.read_ledger().unwrap().unwrap();
    assert!((700..=896).contains(&ledger), "{ledger}");
}

#[test]
fn a_unit_a_reader_holds_stays_and_the_next_goes() {
    let scratch = Scratch::new("room-held");
    let root = scratch.dir.join("store");
    for name in ["u1", "u2", "u3"] {
        unit(&root, name, 300);
    }
    let reader = crate::capped_store::hold_unit(&root.join("u1/f"))
        .unwrap()
        .unwrap();
    let room = Room {
        root: &root,
        cap_kib: 1024,
    };
    assert!(fits(&room, 300, || Ok(units(&root))));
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
        cap_kib: 1024,
    };
    let staging = crate::capped_store::stage(&root, root.join("u9"), "big").unwrap();
    fill(&staging.dir().join("f"), 2048);
    let added = room
        .add(
            staging,
            || Ok(Vec::new()),
            |_| panic!("a unit over the cap was put"),
        )
        .unwrap();
    assert!(
        matches!(added, Added::NoRoom { kib } if kib >= 2048),
        "{added:?}"
    );
    assert_eq!(names(&root), Vec::<String>::new());
}

#[test]
fn an_add_puts_its_unit_in_place_before_another_add_measures_the_store() {
    let scratch = Scratch::new("room-turn");
    let root = scratch.dir.join("store");
    let room = Room {
        root: &root,
        cap_kib: 1024,
    };
    let staging = crate::capped_store::stage(&root, root.join("u1"), "turn").unwrap();
    fill(&staging.dir().join("f"), 100);
    let added = room
        .add(
            staging,
            || Ok(Vec::new()),
            |staging| {
                let lock = std::fs::File::open(root.join(LOCK)).unwrap();
                assert!(
                    !crate::flock::try_lock(&lock, libc::LOCK_EX, &root.join(LOCK)).unwrap(),
                    "another add could take its turn before this unit is in place"
                );
                staging.place()
            },
        )
        .unwrap();
    assert_eq!(added, Added::Put);
    assert_eq!(names(&root), ["u1"]);
}

#[test]
fn a_held_unit_that_lacks_its_file_fails_the_listing() {
    let scratch = Scratch::new("store-room-held");
    let root = scratch.dir.join("store");
    unit(&root, "u1", 1);
    let held_through = |folder| crate::capped_store::held_through(folder, "f");
    let held = units_used_through(vec![root.join("u1")], "f", held_through).unwrap();
    assert_eq!(held[0].folder.reader_lock, Some(root.join("u1/f")));
    std::fs::remove_file(root.join("u1/f")).unwrap();
    let Err(failed) = units_used_through(vec![root.join("u1")], "f", held_through) else {
        panic!("the listing of a unit that lacks its file passed");
    };
    let failed = failed.text();
    assert!(failed.contains("lacks its f"), "{failed}");
}

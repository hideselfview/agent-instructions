use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::mpsc;

use super::*;
use crate::testing::Scratch;

fn room(load: f64) -> Room {
    Room {
        cores: 14,
        load,
        band: Band::parse("10", "17.5").unwrap(),
    }
}

#[test]
fn a_machine_with_no_compile_running_takes_one_however_loaded() {
    assert!(admits(room(136.0), 0, 0));
}

#[test]
fn a_loaded_machine_takes_no_second_compile() {
    assert!(!admits(room(136.0), 1, 0));
    assert!(!admits(room(17.0), 1, 0));
}

#[test]
fn a_machine_with_the_cores_of_one_more_run_under_its_band_takes_a_second() {
    assert!(admits(room(3.0), 1, 0));
}

#[test]
fn a_run_that_started_in_the_last_minute_counts_as_its_cores_before_the_load_shows_it() {
    assert!(!admits(room(3.0), 1, 1));
}

#[test]
fn a_bigger_machine_takes_more_compiles() {
    let big = Room {
        cores: 64,
        load: 10.0,
        band: Band::of_cores(64),
    };
    assert!(admits(big, 1, 0));
    assert!(admits(big, 2, 0));
}

#[test]
fn runs_wait_in_the_order_they_joined_and_one_runs_at_a_time_on_a_loaded_machine() {
    let scratch = Scratch::new("compile-slots-order");
    let places = scratch.places();
    let clock = AtomicI64::new(1_000_000);
    let now = || clock.fetch_add(1000, Ordering::SeqCst);
    let loaded = || Ok(room(136.0));
    let first = take(&places, &loaded, &now, &|_| {}).unwrap();

    let (said, heard) = mpsc::channel();
    let (second_ran, second_slot) = mpsc::channel();
    let (third_said, third_waits) = mpsc::channel();
    let (events, happened) = mpsc::channel();
    std::thread::scope(|scope| {
        let (places, now, loaded) = (&places, &now, &loaded);
        let second_events = events.clone();
        scope.spawn(move || {
            let slot = take(places, loaded, now, &|words| {
                let _ = said.send(words);
            })
            .unwrap();
            second_ran.send(()).unwrap();
            // Held until the third run has said that it waits behind this one.
            third_waits.recv().unwrap();
            second_events.send("the second ends").unwrap();
            drop(slot);
        });
        // The second run waits behind the first.
        assert!(heard.recv().unwrap().contains("compiles 1 app build runs"));
        drop(first);
        second_slot.recv().unwrap();
        scope.spawn(move || {
            let _slot = take(places, loaded, now, &|words| {
                let _ = third_said.send(words);
            })
            .unwrap();
            events.send("the third runs").unwrap();
        });
    });
    assert_eq!(
        happened.iter().collect::<Vec<_>>(),
        ["the second ends", "the third runs"]
    );
    assert_eq!(
        std::fs::read_dir(dir_of(&places))
            .unwrap()
            .filter(
                |entry| parse(&crate::checkout::file_name(&entry.as_ref().unwrap().path()))
                    .is_some()
            )
            .count(),
        0
    );
}

#[test]
fn the_file_of_a_run_whose_process_ended_does_not_count() {
    let scratch = Scratch::new("compile-slots-dead");
    let places = scratch.places();
    let dir = dir_of(&places);
    std::fs::create_dir_all(&dir).unwrap();
    // A pid no process has.
    let dead = dir.join(file_name(true, 1, i32::MAX as u32));
    std::fs::write(&dead, "").unwrap();
    let loaded = || Ok(room(136.0));
    let slot = take(&places, &loaded, &|| 2_000_000, &|_| {}).unwrap();
    assert!(!dead.exists());
    drop(slot);
}

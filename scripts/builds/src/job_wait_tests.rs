use super::*;
use crate::testing::Scratch;
use std::sync::mpsc::channel;

/// A job's process that waits for another job's lock gives the job's cores
/// back while it waits, and has them again once it holds the lock.
#[test]
fn a_job_holds_no_cores_while_its_process_waits_for_another_jobs_lock() {
    let scratch = Scratch::new("job-wait-lends");
    let places = scratch.places();
    let _job = crate::reservations::Reservation::in_ledger_for_test(&places, crate::host::LOCAL, 4);
    let reserved = |places: &Places| {
        crate::reservations::read(places)
            .unwrap()
            .reserved_on()
            .get(crate::host::LOCAL)
            .copied()
            .unwrap_or(0)
    };
    assert_eq!(reserved(&places), 4);
    let path = scratch.dir.join("other-job.lock");
    let other = crate::flock::lock_creating(&path, libc::LOCK_EX).unwrap();
    let (said, heard) = channel::<String>();
    let waiting = {
        let (places, path, ssh) = (places.clone(), path.clone(), scratch.ssh());
        std::thread::spawn(move || {
            wait_for(
                &places,
                &ssh,
                &path,
                libc::LOCK_EX,
                "holds a test lock",
                &|words| {
                    said.send(words).ok();
                },
            )
        })
    };
    let words = heard.recv().unwrap();
    assert_eq!(words, "a test gives its 4 cores back while it waits");
    assert_eq!(reserved(&places), 0);
    drop(other);
    let _lock = waiting.join().unwrap().unwrap();
    assert_eq!(reserved(&places), 4);
}

/// A process in no job's reservation takes a free lock at once and waits
/// for a held one as it is.
#[test]
fn a_process_in_no_job_waits_for_a_lock_as_it_is() {
    let scratch = Scratch::new("job-wait-alone");
    let places = scratch.places();
    let path = scratch.dir.join("free.lock");
    let _lock = wait_for(
        &places,
        &scratch.ssh(),
        &path,
        libc::LOCK_EX,
        "holds a test lock",
        &|said| panic!("{said}"),
    )
    .unwrap();
}
